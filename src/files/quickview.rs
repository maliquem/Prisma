//! Item 7.6 — Instant Multi-Format `QuickView` (`Space` Modal & Debounced Hover Preview Card).
//!
//! Architectural guarantees:
//! - `< 1 ms` UI thread cost: all disk I/O, WIC HDR10 tonemapping, MediaFoundation PCM decoding,
//!   syntax lexing, Markdown parsing, PDF text extraction, TrueType `name` parsing, and archive
//!   listing execute on a single cancellable `BelowNormal` background worker (latest-wins slot).
//! - Strict Zero-Hydration Cloud Guard: verified both via `FsEntry::is_cloud_only()` on the UI
//!   thread AND re-checked via `crate::sys::mft::path_is_cloud_placeholder` on the worker before
//!   opening any file handle. Never downloads OneDrive / DriveFS / iCloud placeholders implicitly.
//! - Direct2D/DirectWrite native rendering for all 7 required formats:
//!   1. SDR & HDR10 Images (`.png`, `.jpg`, `.jpeg`, `.webp`, `.avif`, `.bmp`, `.gif`, `.ico`,
//!      `.tif`, `.tiff`, `.jxr`, `.wdp`, `.hdr`, `.svg`) up to `1600 px` with `Fit`/`1:1` zoom.
//!   2. Audio & Video with smooth rounded harmonic micro-pill waveform (pure-Rust WAV PCM +
//!      MediaFoundation `IMFSourceReader` bounded to 180 s / `< 220 ms`), video poster frame,
//!      metadata strip, and explicit user-triggered `Play / Stop` audio preview via `waveOut`.
//!   3. Source Code with zero-panic OKLCH-harmonized syntax highlighting, monospace gutter,
//!      `<= 128 KiB` bounded read, UTF-8/UTF-16 BOM detection, and Hex+ASCII fallback for binaries.
//!   4. Styled Markdown (`.md`, `.markdown`) editorial DirectWrite layout.
//!   5. PDF (`.pdf`) via `crate::sys::safeupd::pdf_text`, `/Count` page counter, and Shell poster.
//!   6. Custom Fonts (`.ttf`, `.otf`, `.ttc`) live typeface waterfall (`14/22/34/48 pt`) via
//!      DirectWrite custom font set (`IDWriteFactory5`) + `AddFontResourceExW(..., FR_PRIVATE)` RAII.
//!   7. Archives (`.tar.lz4`, `.tlz4`, `.zip`, `.7z`, `.tar.gz`, `.tgz`, `.tar`, `.rar`) entry tree, compression ratio,
//!      and `"Browse inside archive (Enter)"` / `"Extract here"` actions.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, D2D1_DRAW_TEXT_OPTIONS_CLIP};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Gdi::{AddFontResourceExW, RemoveFontResourceExW, FR_PRIVATE};
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
    waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MFCreateMediaType, MFCreateSourceReaderFromURL, MFShutdown,
    MFStartup, MFAudioFormat_Float, MFAudioFormat_PCM, MFMediaType_Audio, MFSTARTUP_LITE,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::files::archive::{self, ArchiveEntry};
use crate::files::fs_list::{format_size, format_unix_time, FsEntry};
use crate::files::thumbs::{self, DecodedThumb};
use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

// ---------- Constants & Limits ----------

pub const HOVER_PREVIEW_DEBOUNCE_MS: u32 = 420;
pub const WAVEFORM_BUCKETS: usize = 96;
const MAX_CODE_READ_BYTES: usize = 128 * 1024;
const MAX_PDF_READ_BYTES: usize = 4 * 1024 * 1024;
const MAX_FONT_READ_BYTES: usize = 16 * 1024 * 1024;
const MAX_AUDIO_DECODE_SECS: f64 = 180.0;
const MAX_AUDIO_DECODE_WALL_MS: u128 = 220;
const MAX_ARCHIVE_PREVIEW_ROWS: usize = 40;
const MAX_HEX_BYTES: usize = 8 * 1024;

// ---------- Format Classification ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickViewFormat {
    CloudPlaceholder,
    Directory,
    Image,
    Audio,
    Video,
    Code,
    Markdown,
    Pdf,
    Font,
    Archive,
    BinaryHex,
}

pub fn classify_quickview_format(ext_lower: &str, is_dir: bool, is_cloud_only: bool) -> QuickViewFormat {
    if is_cloud_only {
        return QuickViewFormat::CloudPlaceholder;
    }
    if is_dir {
        return QuickViewFormat::Directory;
    }
    match ext_lower {
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "bmp" | "gif" | "ico" | "tif" | "tiff"
        | "jxr" | "wdp" | "hdr" | "svg" => QuickViewFormat::Image,
        "wav" | "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" => QuickViewFormat::Audio,
        "mp4" | "mkv" | "webm" | "mov" | "avi" => QuickViewFormat::Video,
        "md" | "markdown" => QuickViewFormat::Markdown,
        "pdf" => QuickViewFormat::Pdf,
        "ttf" | "otf" | "ttc" => QuickViewFormat::Font,
        "zip" | "7z" | "tar" | "tgz" | "gz" | "rar" | "tlz4" => QuickViewFormat::Archive,
        "rs" | "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "hxx" | "cs" | "py" | "js" | "mjs"
        | "cjs" | "ts" | "tsx" | "jsx" | "json" | "toml" | "yaml" | "yml" | "ini" | "cfg"
        | "conf" | "ps1" | "bat" | "cmd" | "sh" | "bash" | "zsh" | "html" | "htm" | "css"
        | "scss" | "sql" | "hlsl" | "wgsl" | "glsl" | "vert" | "frag" | "xml" | "log" | "txt"
        | "csv" | "tsv" | "gitignore" | "env" => QuickViewFormat::Code,
        _ => QuickViewFormat::BinaryHex,
    }
}

pub fn classify_path_format(path: &Path, ext_lower: &str, is_dir: bool, is_cloud_only: bool) -> QuickViewFormat {
    if is_cloud_only {
        return QuickViewFormat::CloudPlaceholder;
    }
    if !is_dir && archive::is_supported_archive_path(path) {
        return QuickViewFormat::Archive;
    }
    classify_quickview_format(ext_lower, is_dir, is_cloud_only)
}

// ---------- Code Syntax Lexer (Zero-Panic, Multi-Line Block Comments) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    TypeOrMacro,
    StringLit,
    Comment,
    Number,
    Punct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSpan {
    pub text: String,
    pub kind: TokenKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeLine {
    pub line_no: usize,
    pub spans: Vec<CodeSpan>,
}

fn lang_uses_hash_comments(ext: &str) -> bool {
    matches!(
        ext,
        "py" | "sh" | "bash" | "zsh" | "ps1" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf"
    )
}

fn lang_uses_dash_comments(ext: &str) -> bool {
    ext == "sql"
}

fn is_keyword(word: &str, ext: &str) -> bool {
    match ext {
        "rs" => matches!(
            word,
            "fn" | "let" | "mut" | "pub" | "struct" | "enum" | "impl" | "trait" | "for" | "in"
                | "while" | "loop" | "if" | "else" | "match" | "return" | "break" | "continue"
                | "use" | "mod" | "crate" | "super" | "self" | "Self" | "const" | "static"
                | "unsafe" | "async" | "await" | "where" | "type" | "as" | "ref" | "move"
                | "true" | "false" | "extern" | "dyn"
        ),
        "py" => matches!(
            word,
            "def" | "class" | "if" | "elif" | "else" | "for" | "while" | "in" | "not" | "and"
                | "or" | "return" | "yield" | "import" | "from" | "as" | "with" | "try"
                | "except" | "finally" | "raise" | "pass" | "break" | "continue" | "lambda"
                | "async" | "await" | "True" | "False" | "None" | "global" | "nonlocal"
        ),
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => matches!(
            word,
            "function" | "const" | "let" | "var" | "return" | "if" | "else" | "for" | "while"
                | "do" | "switch" | "case" | "default" | "break" | "continue" | "import"
                | "export" | "from" | "class" | "extends" | "new" | "this" | "super" | "try"
                | "catch" | "finally" | "throw" | "async" | "await" | "typeof" | "instanceof"
                | "interface" | "type" | "enum" | "implements" | "public" | "private"
                | "readonly" | "true" | "false" | "null" | "undefined"
        ),
        "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "hxx" | "cs" | "hlsl" | "glsl" | "wgsl" => {
            matches!(
                word,
                "if" | "else" | "for" | "while" | "do" | "switch" | "case" | "default" | "return"
                    | "break" | "continue" | "struct" | "class" | "enum" | "union" | "const"
                    | "static" | "extern" | "inline" | "virtual" | "override" | "namespace"
                    | "using" | "template" | "typename" | "public" | "private" | "protected"
                    | "void" | "auto" | "fn" | "let" | "var" | "uniform" | "cbuffer" | "true"
                    | "false" | "nullptr" | "null" | "new" | "delete" | "sizeof" | "typedef"
            )
        }
        "sql" => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT" | "FROM" | "WHERE" | "JOIN" | "LEFT" | "RIGHT" | "INNER" | "ON" | "GROUP"
                | "BY" | "ORDER" | "LIMIT" | "INSERT" | "INTO" | "VALUES" | "UPDATE" | "SET"
                | "DELETE" | "CREATE" | "TABLE" | "INDEX" | "DROP" | "ALTER" | "AS" | "AND"
                | "OR" | "NOT" | "NULL" | "DISTINCT" | "HAVING"
        ),
        "ps1" | "sh" | "bash" | "zsh" | "bat" | "cmd" => matches!(
            word.to_ascii_lowercase().as_str(),
            "if" | "else" | "elseif" | "elif" | "then" | "fi" | "for" | "foreach" | "while"
                | "do" | "done" | "function" | "param" | "return" | "switch" | "try" | "catch"
                | "finally" | "exit" | "set" | "echo" | "local" | "export" | "true" | "false"
        ),
        "json" | "toml" | "yaml" | "yml" => matches!(word, "true" | "false" | "null"),
        _ => false,
    }
}

fn push_span(spans: &mut Vec<CodeSpan>, kind: TokenKind, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.kind == kind {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(CodeSpan {
        text: text.to_string(),
        kind,
    });
}

/// Zero-panic streaming tokenizer for source code preview.
pub fn tokenize_code_lines(source: &str, ext_lower: &str, max_lines: usize) -> Vec<CodeLine> {
    let hash_comments = lang_uses_hash_comments(ext_lower);
    let dash_comments = lang_uses_dash_comments(ext_lower);
    let c_block_comments = !matches!(ext_lower, "py" | "toml" | "yaml" | "yml" | "ini" | "txt" | "log");
    let mut in_block_comment = false;
    let mut out = Vec::new();

    for (idx, raw_line) in source.lines().take(max_lines).enumerate() {
        // Expand tabs cleanly to 4 spaces for consistent monospace column alignment.
        let line_owned;
        let line: &str = if raw_line.contains('\t') {
            line_owned = raw_line.replace('\t', "    ");
            &line_owned
        } else {
            raw_line
        };
        let bytes = line.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut spans: Vec<CodeSpan> = Vec::new();

        while i < len {
            if in_block_comment {
                if let Some(rel) = line[i..].find("*/") {
                    let end = i + rel + 2;
                    push_span(&mut spans, TokenKind::Comment, &line[i..end]);
                    i = end;
                    in_block_comment = false;
                } else {
                    push_span(&mut spans, TokenKind::Comment, &line[i..]);
                    break;
                }
                continue;
            }

            let b = bytes[i];

            // Line comments (`//`, `#`, `--`) and block comments (`/*`).
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' && !matches!(ext_lower, "txt" | "log") {
                push_span(&mut spans, TokenKind::Comment, &line[i..]);
                break;
            }
            if c_block_comments && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                if let Some(rel) = line[i + 2..].find("*/") {
                    let end = i + 2 + rel + 2;
                    push_span(&mut spans, TokenKind::Comment, &line[i..end]);
                    i = end;
                } else {
                    push_span(&mut spans, TokenKind::Comment, &line[i..]);
                    in_block_comment = true;
                    break;
                }
                continue;
            }
            if hash_comments && b == b'#' {
                push_span(&mut spans, TokenKind::Comment, &line[i..]);
                break;
            }
            if dash_comments && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
                push_span(&mut spans, TokenKind::Comment, &line[i..]);
                break;
            }

            // Preprocessor directives / attributes (`#include`, `#[...]`).
            if b == b'#' && matches!(ext_lower, "c" | "cpp" | "cc" | "h" | "hpp" | "hlsl" | "glsl") {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                push_span(&mut spans, TokenKind::TypeOrMacro, &line[start..i]);
                continue;
            }

            // Strings (`"`, `'`, `` ` ``). Avoid treating Rust lifetimes `'a` as single-quoted strings.
            if b == b'"' || b == b'`' || (b == b'\'' && !(ext_lower == "rs" && i + 1 < len && bytes[i + 1].is_ascii_alphabetic() && bytes.get(i + 2) != Some(&b'\''))) {
                let quote = b;
                let start = i;
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        // Advance past the full escaped UTF-8 codepoint to stay on a valid char boundary.
                        let next_len = line[i + 1..].chars().next().map_or(1, char::len_utf8);
                        i += 1 + next_len;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    // Advance by full UTF-8 char to stay on valid char boundaries.
                    let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                }
                push_span(&mut spans, TokenKind::StringLit, &line[start..i]);
                continue;
            }

            // Numbers.
            if b.is_ascii_digit() {
                let start = i;
                i += 1;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric()
                        || bytes[i] == b'_'
                        || (bytes[i] == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)))
                {
                    i += 1;
                }
                push_span(&mut spans, TokenKind::Number, &line[start..i]);
                continue;
            }

            // Identifiers / Keywords / Types / Macros.
            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &line[start..i];
                let is_macro = i < len && bytes[i] == b'!';
                let kind = if is_macro {
                    i += 1;
                    TokenKind::TypeOrMacro
                } else if is_keyword(word, ext_lower) {
                    TokenKind::Keyword
                } else if word.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                    && word.len() >= 2
                {
                    TokenKind::TypeOrMacro
                } else {
                    TokenKind::Plain
                };
                push_span(&mut spans, kind, &line[start..i]);
                continue;
            }

            // Punctuation or UTF-8 characters.
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            let kind = if b.is_ascii_punctuation() {
                TokenKind::Punct
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, kind, &line[i..i + ch_len]);
            i += ch_len;
        }

        out.push(CodeLine {
            line_no: idx + 1,
            spans,
        });
    }

    out
}

/// Decodes bounded file bytes into UTF-8 text (handling UTF-8 BOM, UTF-16LE/BE BOM) or returns
/// `None` if binary NUL bytes indicate a non-text file.
pub fn decode_bounded_text(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(&bytes[3..]).into_owned());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&u16s));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&u16s));
    }
    // Check first 4 KiB for NUL bytes (reliable binary detection).
    let probe_len = bytes.len().min(4096);
    if bytes[..probe_len].contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Formats bounded binary bytes into a clean Hex + ASCII inspector table.
pub fn format_hex_dump_lines(bytes: &[u8]) -> Vec<String> {
    let slice = &bytes[..bytes.len().min(MAX_HEX_BYTES)];
    let mut lines = Vec::with_capacity(slice.len().div_ceil(16));
    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        let offset = row_idx * 16;
        let mut s = format!("{offset:08X}  ");
        for i in 0..16 {
            if i == 8 {
                s.push(' ');
            }
            if let Some(&b) = chunk.get(i) {
                s.push_str(&format!("{b:02X} "));
            } else {
                s.push_str("   ");
            }
        }
        s.push_str(" |");
        for &b in chunk {
            let c = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            s.push(c);
        }
        s.push('|');
        lines.push(s);
    }
    lines
}

// ---------- Markdown Editorial Parser ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdSpanStyle {
    Regular,
    Bold,
    Italic,
    Code,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdSpan {
    pub text: String,
    pub style: MdSpanStyle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading { level: u8, spans: Vec<MdSpan> },
    Paragraph { spans: Vec<MdSpan> },
    Bullet { prefix: String, indent: u8, spans: Vec<MdSpan> },
    Blockquote { spans: Vec<MdSpan> },
    CodeBlock { lang: String, lines: Vec<String> },
    Rule,
}

pub fn parse_md_inline(raw: &str) -> Vec<MdSpan> {
    let mut spans = Vec::new();
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush_plain = |out: &mut Vec<MdSpan>, src: &str, start: usize, end: usize| {
        if end > start {
            out.push(MdSpan {
                text: src[start..end].to_string(),
                style: MdSpanStyle::Regular,
            });
        }
    };

    while i < len {
        // Inline code: `...`
        if bytes[i] == b'`' {
            if let Some(rel) = raw[i + 1..].find('`') {
                flush_plain(&mut spans, raw, plain_start, i);
                let code = &raw[i + 1..i + 1 + rel];
                if !code.is_empty() {
                    spans.push(MdSpan {
                        text: code.to_string(),
                        style: MdSpanStyle::Code,
                    });
                }
                i = i + 1 + rel + 1;
                plain_start = i;
                continue;
            }
        }
        // Bold: **...**
        if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'*' {
            if let Some(rel) = raw[i + 2..].find("**") {
                flush_plain(&mut spans, raw, plain_start, i);
                let inner = &raw[i + 2..i + 2 + rel];
                if !inner.is_empty() {
                    spans.push(MdSpan {
                        text: inner.to_string(),
                        style: MdSpanStyle::Bold,
                    });
                }
                i = i + 2 + rel + 2;
                plain_start = i;
                continue;
            }
        }
        // Italic: *...*
        if bytes[i] == b'*' {
            if let Some(rel) = raw[i + 1..].find('*') {
                if rel > 0 {
                    flush_plain(&mut spans, raw, plain_start, i);
                    spans.push(MdSpan {
                        text: raw[i + 1..i + 1 + rel].to_string(),
                        style: MdSpanStyle::Italic,
                    });
                    i = i + 1 + rel + 1;
                    plain_start = i;
                    continue;
                }
            }
        }
        let ch_len = raw[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    flush_plain(&mut spans, raw, plain_start, len);
    spans
}

pub fn parse_markdown_blocks(src: &str, max_blocks: usize) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_lines: Vec<String> = Vec::new();
    let mut para_buf = String::new();

    let flush_para = |blocks: &mut Vec<MdBlock>, buf: &mut String| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            blocks.push(MdBlock::Paragraph {
                spans: parse_md_inline(trimmed),
            });
        }
        buf.clear();
    };

    for raw_line in src.lines() {
        if blocks.len() >= max_blocks {
            break;
        }
        let trimmed_start = raw_line.trim_start();
        if let Some(rest) = trimmed_start.strip_prefix("```") {
            if in_fence {
                blocks.push(MdBlock::CodeBlock {
                    lang: std::mem::take(&mut fence_lang),
                    lines: std::mem::take(&mut fence_lines),
                });
                in_fence = false;
            } else {
                flush_para(&mut blocks, &mut para_buf);
                in_fence = true;
                fence_lang = rest.trim().to_string();
                fence_lines.clear();
            }
            continue;
        }
        if in_fence {
            if fence_lines.len() < 120 {
                fence_lines.push(raw_line.replace('\t', "    "));
            }
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_para(&mut blocks, &mut para_buf);
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            flush_para(&mut blocks, &mut para_buf);
            blocks.push(MdBlock::Rule);
            continue;
        }
        // Headings `#`, `##`, `###`
        if let Some(hashes) = trimmed.strip_prefix('#') {
            let extra = hashes.bytes().take_while(|&b| b == b'#').count();
            let level = (1 + extra).min(3) as u8;
            let after = &hashes[extra..];
            if after.starts_with(' ') || after.is_empty() {
                flush_para(&mut blocks, &mut para_buf);
                blocks.push(MdBlock::Heading {
                    level,
                    spans: parse_md_inline(after.trim()),
                });
                continue;
            }
        }
        // Blockquote `>`
        if let Some(quoted) = trimmed_start.strip_prefix('>') {
            flush_para(&mut blocks, &mut para_buf);
            blocks.push(MdBlock::Blockquote {
                spans: parse_md_inline(quoted.trim()),
            });
            continue;
        }
        // Unordered bullets `- `, `* `, `+ `
        let indent_spaces = raw_line.len() - trimmed_start.len();
        let indent = (indent_spaces / 2).min(4) as u8;
        if let Some(item) = trimmed_start
            .strip_prefix("- ")
            .or_else(|| trimmed_start.strip_prefix("* "))
            .or_else(|| trimmed_start.strip_prefix("+ "))
        {
            flush_para(&mut blocks, &mut para_buf);
            blocks.push(MdBlock::Bullet {
                prefix: "•".to_string(),
                indent,
                spans: parse_md_inline(item.trim()),
            });
            continue;
        }
        // Ordered bullets `1. `
        let digit_len = trimmed_start.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len > 0 && digit_len <= 4 {
            let after_digits = &trimmed_start[digit_len..];
            if let Some(item) = after_digits.strip_prefix(". ") {
                flush_para(&mut blocks, &mut para_buf);
                blocks.push(MdBlock::Bullet {
                    prefix: format!("{}.", &trimmed_start[..digit_len]),
                    indent,
                    spans: parse_md_inline(item.trim()),
                });
                continue;
            }
        }

        if !para_buf.is_empty() {
            para_buf.push(' ');
        }
        para_buf.push_str(trimmed);
    }

    if in_fence && !fence_lines.is_empty() {
        blocks.push(MdBlock::CodeBlock {
            lang: fence_lang,
            lines: fence_lines,
        });
    } else {
        flush_para(&mut blocks, &mut para_buf);
    }

    blocks
}

// ---------- PDF Page Count Parser ----------

/// Extracts `/Count N` from PDF `/Type /Pages` dictionaries (scanning head/tail safely).
pub fn parse_pdf_page_count(bytes: &[u8]) -> Option<u32> {
    let mut best: Option<u32> = None;
    let mut pos = 0usize;
    let needle = b"/Count";
    while pos + needle.len() < bytes.len() {
        let Some(rel) = bytes[pos..].windows(needle.len()).position(|w| w == needle) else {
            break;
        };
        let mut idx = pos + rel + needle.len();
        pos = idx;
        // Skip PDF whitespace.
        while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t' | b'\r' | b'\n') {
            idx += 1;
        }
        let num_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() && idx - num_start < 7 {
            idx += 1;
        }
        if idx > num_start {
            // Confirm nearby `/Pages` context (within 256 bytes before or after) to avoid false hits.
            let ctx_start = (pos.saturating_sub(256)).min(bytes.len());
            let ctx_end = (idx + 256).min(bytes.len());
            let ctx = &bytes[ctx_start..ctx_end];
            if ctx.windows(6).any(|w| w == b"/Pages") {
                if let Ok(s) = std::str::from_utf8(&bytes[num_start..idx]) {
                    if let Ok(n) = s.parse::<u32>() {
                        if n > 0 {
                            best = Some(best.map_or(n, |cur| cur.max(n)));
                        }
                    }
                }
            }
        }
    }
    best
}

// ---------- TrueType / OpenType Font Metadata Parser & Private Registration ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontMetadata {
    pub family: String,
    pub subfamily: String,
    pub version: String,
    pub format_label: &'static str,
    pub num_glyphs: u16,
}

fn be_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Pure-Rust TrueType / OpenType (`sfnt` / `ttcf`) `name` and `maxp` table parser.
pub fn parse_font_metadata(bytes: &[u8], fallback_name: &str) -> FontMetadata {
    let mut meta = FontMetadata {
        family: fallback_name.to_string(),
        subfamily: "Regular".to_string(),
        version: String::new(),
        format_label: "Font",
        num_glyphs: 0,
    };
    if bytes.len() < 12 {
        return meta;
    }

    let font_offset = if &bytes[0..4] == b"ttcf" {
        meta.format_label = "TrueType Collection";
        be_u32(bytes, 12).unwrap_or(0) as usize
    } else {
        0usize
    };
    if font_offset + 12 > bytes.len() {
        return meta;
    }

    let sfnt_tag = &bytes[font_offset..font_offset + 4];
    if meta.format_label == "Font" {
        meta.format_label = match sfnt_tag {
            b"OTTO" => "OpenType CFF",
            [0x00, 0x01, 0x00, 0x00] | b"true" => "TrueType",
            _ => "Font",
        };
    }

    let num_tables = be_u16(bytes, font_offset + 4).unwrap_or(0) as usize;
    let mut name_table: Option<(usize, usize)> = None;
    let mut maxp_table: Option<(usize, usize)> = None;

    for t in 0..num_tables.min(64) {
        let rec = font_offset + 12 + t * 16;
        if rec + 16 > bytes.len() {
            break;
        }
        let tag = &bytes[rec..rec + 4];
        let off = be_u32(bytes, rec + 8).unwrap_or(0) as usize;
        let len = be_u32(bytes, rec + 12).unwrap_or(0) as usize;
        if off.saturating_add(len) > bytes.len() {
            continue;
        }
        if tag == b"name" {
            name_table = Some((off, len));
        } else if tag == b"maxp" {
            maxp_table = Some((off, len));
        }
    }

    if let Some((off, len)) = maxp_table {
        if len >= 6 {
            meta.num_glyphs = be_u16(bytes, off + 4).unwrap_or(0);
        }
    }

    if let Some((off, len)) = name_table {
        if len >= 6 {
            let count = be_u16(bytes, off + 2).unwrap_or(0) as usize;
            let str_storage = off + be_u16(bytes, off + 4).unwrap_or(0) as usize;
            let mut best_family: Option<(u8, String)> = None;
            let mut best_sub: Option<(u8, String)> = None;
            let mut best_ver: Option<(u8, String)> = None;

            for r in 0..count.min(256) {
                let rec = off + 6 + r * 12;
                if rec + 12 > off + len {
                    break;
                }
                let plat = be_u16(bytes, rec).unwrap_or(0);
                let _enc = be_u16(bytes, rec + 2).unwrap_or(0);
                let lang = be_u16(bytes, rec + 4).unwrap_or(0);
                let name_id = be_u16(bytes, rec + 6).unwrap_or(0);
                let slen = be_u16(bytes, rec + 8).unwrap_or(0) as usize;
                let soff = str_storage.saturating_add(be_u16(bytes, rec + 10).unwrap_or(0) as usize);
                if soff.saturating_add(slen) > bytes.len() || slen == 0 {
                    continue;
                }
                // Priority: Windows Unicode EN-US (3) > Windows Unicode any (2) > Unicode (2) > MacRoman (1)
                let (prio, decoded) = match plat {
                    3 | 0 => {
                        let u16s: Vec<u16> = bytes[soff..soff + slen]
                            .chunks_exact(2)
                            .map(|c| u16::from_be_bytes([c[0], c[1]]))
                            .collect();
                        let p = if plat == 3 && lang == 0x0409 { 3 } else { 2 };
                        (p, String::from_utf16_lossy(&u16s))
                    }
                    1 => {
                        let s: String = bytes[soff..soff + slen]
                            .iter()
                            .map(|&b| b as char)
                            .collect();
                        (1, s)
                    }
                    _ => continue,
                };
                let cleaned = decoded.trim().to_string();
                if cleaned.is_empty() {
                    continue;
                }
                match name_id {
                    1 | 16 => {
                        let bonus = if name_id == 16 { prio + 1 } else { prio };
                        if best_family.as_ref().is_none_or(|(p, _)| bonus > *p) {
                            best_family = Some((bonus, cleaned));
                        }
                    }
                    2 | 17 => {
                        let bonus = if name_id == 17 { prio + 1 } else { prio };
                        if best_sub.as_ref().is_none_or(|(p, _)| bonus > *p) {
                            best_sub = Some((bonus, cleaned));
                        }
                    }
                    5 => {
                        if best_ver.as_ref().is_none_or(|(p, _)| prio > *p) {
                            best_ver = Some((prio, cleaned));
                        }
                    }
                    _ => {}
                }
            }
            if let Some((_, f)) = best_family {
                meta.family = f;
            }
            if let Some((_, s)) = best_sub {
                meta.subfamily = s;
            }
            if let Some((_, v)) = best_ver {
                meta.version = v;
            }
        }
    }

    meta
}

/// RAII guard for private process-only font registration (`FR_PRIVATE`), ensuring zero pollution
/// of Windows system fonts when QuickView switches files or closes.
struct PrivateFontGuard {
    path_wide: Vec<u16>,
    registered: bool,
    dwrite_collection: Option<IDWriteFontCollection1>,
}

impl PrivateFontGuard {
    fn register(path: &Path) -> Self {
        let mut path_wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
        path_wide.push(0);
        let registered = unsafe {
            AddFontResourceExW(PCWSTR(path_wide.as_ptr()), FR_PRIVATE, None) > 0
        };
        let dwrite_collection = build_dwrite_custom_font_collection(path);
        Self {
            path_wide,
            registered,
            dwrite_collection,
        }
    }
}

impl Drop for PrivateFontGuard {
    fn drop(&mut self) {
        self.dwrite_collection = None;
        if self.registered {
            unsafe {
                let _ = RemoveFontResourceExW(PCWSTR(self.path_wide.as_ptr()), FR_PRIVATE.0, None);
            }
        }
    }
}

fn build_dwrite_custom_font_collection(path: &Path) -> Option<IDWriteFontCollection1> {
    unsafe {
        let factory5: IDWriteFactory5 =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let wpath = HSTRING::from(path.as_os_str());
        let font_file = factory5.CreateFontFileReference(PCWSTR(wpath.as_ptr()), None).ok()?;
        let builder = factory5.CreateFontSetBuilder().ok()?;
        builder.AddFontFile(&font_file).ok()?;
        let font_set = builder.CreateFontSet().ok()?;
        factory5.CreateFontCollectionFromFontSet(&font_set).ok()
    }
}

// ---------- Audio / Video Waveform Extraction (WAV + MediaFoundation IMFSourceReader) ----------

#[derive(Clone, Debug)]
pub struct WaveformBucket {
    pub peak: f32,
    pub rms: f32,
}

#[derive(Clone, Debug)]
pub struct MediaPreviewData {
    pub is_video: bool,
    pub buckets: Vec<WaveformBucket>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: String,
    pub video_dims: Option<(u32, u32)>,
    pub poster: Option<DecodedThumb>,
}

/// Downsamples an arbitrary mono amplitude envelope (`|sample| in 0..=1`) into `bucket_count`
/// normalized `(peak, rms)` buckets suitable for smooth harmonic capsule rendering.
pub fn downsample_waveform_buckets(samples_abs: &[f32], bucket_count: usize) -> Vec<WaveformBucket> {
    let n = bucket_count.max(1);
    if samples_abs.is_empty() {
        return vec![WaveformBucket { peak: 0.0, rms: 0.0 }; n];
    }
    let mut out = Vec::with_capacity(n);
    let total = samples_abs.len();
    let mut global_peak = 0.001f32;
    for b in 0..n {
        let start = (b * total) / n;
        let end = (((b + 1) * total) / n).max(start + 1).min(total);
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        let count = (end - start) as f64;
        for &v in &samples_abs[start..end] {
            let a = v.abs().clamp(0.0, 1.0);
            if a > peak {
                peak = a;
            }
            sum_sq += (a as f64) * (a as f64);
        }
        let rms = if count > 0.0 {
            (sum_sq / count).sqrt() as f32
        } else {
            0.0
        };
        if peak > global_peak {
            global_peak = peak;
        }
        out.push(WaveformBucket { peak, rms });
    }
    // Gentle normalization so quiet tracks remain clearly legible without blowing out silence.
    let gain = if global_peak > 0.02 {
        (1.0 / global_peak).min(3.5)
    } else {
        1.0
    };
    for b in &mut out {
        b.peak = (b.peak * gain).clamp(0.0, 1.0);
        b.rms = (b.rms * gain).clamp(0.0, b.peak);
    }
    out
}

/// Fast pure-Rust WAV RIFF PCM header & waveform parser (supports 8/16/24/32-bit PCM & 32-bit float).
pub fn parse_wav_waveform_bytes(bytes: &[u8], bucket_count: usize) -> Option<MediaPreviewData> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_sz = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let avail = bytes.len().saturating_sub(pos);
        let actual_sz = chunk_sz.min(avail);
        if id == b"fmt " && actual_sz >= 16 {
            audio_format = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + actual_sz]);
            break;
        }
        // Chunks are word-aligned (padded to even byte boundary).
        pos = pos.saturating_add(chunk_sz).saturating_add(chunk_sz & 1);
    }

    if channels == 0 || sample_rate == 0 || !matches!(audio_format, 1 | 3) {
        return None;
    }
    let data = data_slice?;
    let bytes_per_sample = (bits_per_sample / 8).max(1) as usize;
    let frame_bytes = bytes_per_sample.saturating_mul(channels as usize);
    if frame_bytes == 0 {
        return None;
    }
    let total_frames = data.len() / frame_bytes;
    let duration_ms = ((total_frames as u64).saturating_mul(1000)) / (sample_rate as u64);

    // Stride to inspect at most ~24,000 evenly-spaced frames across up to 180 s (< 2 ms decode!).
    let max_frames = ((sample_rate as f64) * MAX_AUDIO_DECODE_SECS) as usize;
    let inspect_frames = total_frames.min(max_frames.max(1));
    let target_samples = (bucket_count * 64).max(256);
    let stride = (inspect_frames / target_samples).max(1);

    let mut env = Vec::with_capacity((inspect_frames / stride).min(target_samples + 16));
    let mut f = 0usize;
    while f < inspect_frames {
        let base = f * frame_bytes;
        let mut frame_peak = 0.0f32;
        for ch in 0..(channels as usize) {
            let off = base + ch * bytes_per_sample;
            if off + bytes_per_sample > data.len() {
                break;
            }
            let sample_abs = match (audio_format, bits_per_sample) {
                (1, 8) => ((data[off] as f32 - 128.0) / 128.0).abs(),
                (1, 16) => {
                    let v = i16::from_le_bytes([data[off], data[off + 1]]) as f32;
                    (v / 32768.0).abs()
                }
                (1, 24) => {
                    let sign = if data[off + 2] & 0x80 != 0 { 0xFF } else { 0x00 };
                    let v = i32::from_le_bytes([data[off], data[off + 1], data[off + 2], sign]) as f32;
                    (v / 8_388_608.0).abs()
                }
                (1, 32) => {
                    let v = i32::from_le_bytes([
                        data[off],
                        data[off + 1],
                        data[off + 2],
                        data[off + 3],
                    ]) as f32;
                    (v / 2_147_483_648.0).abs()
                }
                (3, 32) => {
                    let v = f32::from_le_bytes([
                        data[off],
                        data[off + 1],
                        data[off + 2],
                        data[off + 3],
                    ]);
                    if v.is_finite() { v.abs() } else { 0.0 }
                }
                _ => 0.0,
            };
            if sample_abs > frame_peak {
                frame_peak = sample_abs;
            }
        }
        env.push(frame_peak.min(1.0));
        f += stride;
    }

    let codec = if audio_format == 3 {
        format!("WAV IEEE Float {bits_per_sample}-bit")
    } else {
        format!("WAV PCM {bits_per_sample}-bit")
    };

    Some(MediaPreviewData {
        is_video: false,
        buckets: downsample_waveform_buckets(&env, bucket_count),
        duration_ms,
        sample_rate,
        channels,
        codec,
        video_dims: None,
        poster: None,
    })
}

fn decode_media_via_mf(
    path: &Path,
    ext_lower: &str,
    is_video: bool,
    gen: u64,
    latest_gen: &AtomicU64,
) -> Option<MediaPreviewData> {
    if crate::sys::mft::path_is_cloud_placeholder(path) {
        return None;
    }

    // Fast path for `.wav` files <= 32 MiB (zero MediaFoundation startup overhead!).
    if ext_lower == "wav" {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() <= 32 * 1024 * 1024 {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Some(wav) = parse_wav_waveform_bytes(&bytes, WAVEFORM_BUCKETS) {
                        return Some(wav);
                    }
                }
            }
        }
    }

    let poster = if is_video {
        thumbs::decode_shell_item_thumb(path, 720)
    } else {
        None
    };

    if latest_gen.load(Ordering::Acquire) != gen {
        return None;
    }

    unsafe {
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return poster.map(|p| MediaPreviewData {
                is_video,
                buckets: vec![WaveformBucket { peak: 0.0, rms: 0.0 }; WAVEFORM_BUCKETS],
                duration_ms: 0,
                sample_rate: 0,
                channels: 0,
                codec: ext_lower.to_ascii_uppercase(),
                video_dims: Some((p.width, p.height)),
                poster: Some(p),
            });
        }
        struct MfGuard;
        impl Drop for MfGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
        let _mf = MfGuard;

        let wpath = HSTRING::from(path.as_os_str());
        let reader: IMFSourceReader = match MFCreateSourceReaderFromURL(PCWSTR(wpath.as_ptr()), None)
        {
            Ok(r) => r,
            Err(_) => {
                return poster.map(|p| MediaPreviewData {
                    is_video,
                    buckets: vec![WaveformBucket { peak: 0.0, rms: 0.0 }; WAVEFORM_BUCKETS],
                    duration_ms: 0,
                    sample_rate: 0,
                    channels: 0,
                    codec: ext_lower.to_ascii_uppercase(),
                    video_dims: Some((p.width, p.height)),
                    poster: Some(p),
                });
            }
        };

        // Read total duration from presentation descriptor (100-ns units -> ms).
        let mut duration_ms = 0u64;
        if let Ok(prop) = reader.GetPresentationAttribute(
            MF_SOURCE_READER_MEDIASOURCE.0 as u32,
            &MF_PD_DURATION,
        ) {
            if let Ok(hns) = u64::try_from(&prop) {
                duration_ms = hns / 10_000;
            }
        }

        // Read native video frame dimensions if present.
        let mut video_dims = None;
        if is_video {
            if let Ok(vmt) = reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0) {
                if let Ok(packed) = vmt.GetUINT64(&MF_MT_FRAME_SIZE) {
                    let vw = (packed >> 32) as u32;
                    let vh = (packed & 0xFFFF_FFFF) as u32;
                    if vw > 0 && vh > 0 {
                        video_dims = Some((vw, vh));
                    }
                }
            }
        }

        // Configure audio stream to decode to 32-bit float PCM (or 16-bit PCM fallback).
        let audio_stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        let mut use_float = false;
        let mut audio_ready = false;
        if let Ok(mt_float) = MFCreateMediaType() {
            let _ = mt_float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
            let _ = mt_float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
            if reader.SetCurrentMediaType(audio_stream, None, &mt_float).is_ok() {
                use_float = true;
                audio_ready = true;
            }
        }
        if !audio_ready {
            if let Ok(mt_pcm) = MFCreateMediaType() {
                let _ = mt_pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                let _ = mt_pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
                let _ = mt_pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                if reader.SetCurrentMediaType(audio_stream, None, &mt_pcm).is_ok() {
                    audio_ready = true;
                }
            }
        }

        let mut sample_rate = 0u32;
        let mut channels = 0u16;
        if audio_ready {
            if let Ok(cur_mt) = reader.GetCurrentMediaType(audio_stream) {
                sample_rate = cur_mt.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000);
                channels = cur_mt.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2) as u16;
            }
        }

        // Sample audio PCM envelope within strict 180 s media cap & < 220 ms wall-clock budget.
        let mut env_samples: Vec<f32> = Vec::with_capacity(4096);
        let t0 = Instant::now();
        let max_ts_hns = (MAX_AUDIO_DECODE_SECS * 10_000_000.0) as i64;
        if audio_ready && channels > 0 {
            let ch_n = channels as usize;
            loop {
                if latest_gen.load(Ordering::Acquire) != gen {
                    return None;
                }
                if t0.elapsed().as_millis() >= MAX_AUDIO_DECODE_WALL_MS {
                    break;
                }
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample = None;
                if reader
                    .ReadSample(
                        audio_stream,
                        0,
                        Some(&mut stream_idx),
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample),
                    )
                    .is_err()
                {
                    break;
                }
                // MF_SOURCE_READERF_ENDOFSTREAM = 0x2
                if (flags & 0x2) != 0 || ts > max_ts_hns {
                    break;
                }
                if let Some(smp) = sample {
                    if let Ok(buf) = smp.ConvertToContiguousBuffer() {
                        let mut ptr: *mut u8 = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                            if !ptr.is_null() && cur_len > 0 {
                                let slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                                if use_float {
                                    let frame_bytes = ch_n * 4;
                                    let frames = slice.len() / frame_bytes.max(1);
                                    let step = (frames / 32).max(1);
                                    let mut f = 0usize;
                                    while f < frames && env_samples.len() < 16_384 {
                                        let mut pk = 0.0f32;
                                        for c in 0..ch_n {
                                            let o = f * frame_bytes + c * 4;
                                            if o + 4 <= slice.len() {
                                                let v = f32::from_le_bytes([
                                                    slice[o],
                                                    slice[o + 1],
                                                    slice[o + 2],
                                                    slice[o + 3],
                                                ]);
                                                if v.is_finite() {
                                                    pk = pk.max(v.abs());
                                                }
                                            }
                                        }
                                        env_samples.push(pk.min(1.0));
                                        f += step;
                                    }
                                } else {
                                    let frame_bytes = ch_n * 2;
                                    let frames = slice.len() / frame_bytes.max(1);
                                    let step = (frames / 32).max(1);
                                    let mut f = 0usize;
                                    while f < frames && env_samples.len() < 16_384 {
                                        let mut pk = 0.0f32;
                                        for c in 0..ch_n {
                                            let o = f * frame_bytes + c * 2;
                                            if o + 2 <= slice.len() {
                                                let v = i16::from_le_bytes([slice[o], slice[o + 1]]) as f32 / 32768.0;
                                                pk = pk.max(v.abs());
                                            }
                                        }
                                        env_samples.push(pk.min(1.0));
                                        f += step;
                                    }
                                }
                            }
                            let _ = buf.Unlock();
                        }
                    }
                }
            }
        }

        let buckets = downsample_waveform_buckets(&env_samples, WAVEFORM_BUCKETS);
        Some(MediaPreviewData {
            is_video,
            buckets,
            duration_ms,
            sample_rate,
            channels,
            codec: ext_lower.to_ascii_uppercase(),
            video_dims,
            poster,
        })
    }
}

// ---------- Explicit User-Triggered Audio Preview Player (Cancellable `waveOut` + MF) ----------

struct QvAudioPlayer {
    stop_flag: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl QvAudioPlayer {
    fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            playing: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.playing.store(false, Ordering::Release);
    }

    fn start(&mut self, path: PathBuf, hwnd: HWND, ready_msg: u32) {
        self.stop();
        // Zero-Hydration Guard before opening audio!
        if crate::sys::mft::path_is_cloud_placeholder(&path) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(AtomicBool::new(true));
        self.stop_flag = Arc::clone(&stop);
        self.playing = Arc::clone(&playing);
        let hwnd_raw = hwnd.0 as usize;

        self.handle = std::thread::Builder::new()
            .name("prisma-qv-audio".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                    stream_audio_preview_mf(&path, &stop);
                    if com_ok {
                        CoUninitialize();
                    }
                }
                playing.store(false, Ordering::Release);
                if hwnd_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            ready_msg,
                            WPARAM(0),
                            LPARAM(1),
                        );
                    }
                }
            })
            .ok();
    }
}

impl Drop for QvAudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Streams decoded 16-bit PCM audio from `IMFSourceReader` to `waveOut` in bounded chunks,
/// exiting within ~15 ms whenever `stop` is signaled.
unsafe fn stream_audio_preview_mf(path: &Path, stop: &AtomicBool) {
    if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
        return;
    }
    struct MfGuard;
    impl Drop for MfGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
    let _mf = MfGuard;

    let wpath = HSTRING::from(path.as_os_str());
    let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(wpath.as_ptr()), None) else {
        return;
    };
    let audio_stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    let native_ch = reader
        .GetNativeMediaType(audio_stream, 0)
        .ok()
        .and_then(|nmt| nmt.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok())
        .unwrap_or(2);
    let Ok(mt): windows::core::Result<IMFMediaType> = MFCreateMediaType() else {
        return;
    };
    let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
    let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
    let _ = mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
    if native_ch > 2 {
        let _ = mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
    }
    if reader.SetCurrentMediaType(audio_stream, None, &mt).is_err() {
        // Retry without channel downmix constraint if codec requires native channels (we downmix in Rust).
        let Ok(mt_fallback): windows::core::Result<IMFMediaType> = MFCreateMediaType() else {
            return;
        };
        let _ = mt_fallback.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
        let _ = mt_fallback.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
        let _ = mt_fallback.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        if reader
            .SetCurrentMediaType(audio_stream, None, &mt_fallback)
            .is_err()
        {
            return;
        }
    }
    let Ok(cur) = reader.GetCurrentMediaType(audio_stream) else {
        return;
    };
    let sr = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(44_100);
    let decoded_ch = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2).max(1) as usize;
    let out_ch = decoded_ch.min(2) as u16;
    let block_align = out_ch * 2;
    let wfx = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: out_ch,
        nSamplesPerSec: sr,
        nAvgBytesPerSec: sr * block_align as u32,
        nBlockAlign: block_align,
        wBitsPerSample: 16,
        cbSize: 0,
    };

    let mut hwo = HWAVEOUT::default();
    if waveOutOpen(
        Some(&mut hwo),
        WAVE_MAPPER,
        &wfx,
        None,
        None,
        CALLBACK_NULL,
    ) != 0
    {
        return;
    }

    struct WaveOutGuard(HWAVEOUT);
    impl Drop for WaveOutGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = waveOutReset(self.0);
                let _ = waveOutClose(self.0);
            }
        }
    }
    let _wog = WaveOutGuard(hwo);

    const WHDR_DONE: u32 = 0x0000_0001;
    let mut in_flight: VecDeque<(Box<WAVEHDR>, Vec<u8>)> = VecDeque::new();

    while !stop.load(Ordering::Acquire) {
        // Reclaim finished buffers.
        while let Some((hdr, _)) = in_flight.front() {
            // Fence + volatile byte-level read of packed WAVEHDR::dwFlags (alignment-safe).
            std::sync::atomic::fence(Ordering::Acquire);
            let p_flags = std::ptr::addr_of!(hdr.dwFlags) as *const u8;
            let done_flags = u32::from_ne_bytes([
                std::ptr::read_volatile(p_flags),
                std::ptr::read_volatile(p_flags.add(1)),
                std::ptr::read_volatile(p_flags.add(2)),
                std::ptr::read_volatile(p_flags.add(3)),
            ]);
            if (done_flags & WHDR_DONE) != 0 {
                if let Some((mut hdr, _buf)) = in_flight.pop_front() {
                    let _ = waveOutUnprepareHeader(
                        hwo,
                        hdr.as_mut(),
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
            } else {
                break;
            }
        }
        if in_flight.len() >= 4 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        let mut flags = 0u32;
        let mut sample = None;
        if reader
            .ReadSample(audio_stream, 0, None, Some(&mut flags), None, Some(&mut sample))
            .is_err()
        {
            break;
        }
        if (flags & 0x2) != 0 {
            break;
        }
        let Some(smp) = sample else { continue };
        let Ok(buf) = smp.ConvertToContiguousBuffer() else { continue };
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        if buf.Lock(&mut ptr, None, Some(&mut len)).is_err() {
            continue;
        }
        let raw_pcm = if !ptr.is_null() && len > 0 {
            std::slice::from_raw_parts(ptr, len as usize).to_vec()
        } else {
            Vec::new()
        };
        let _ = buf.Unlock();
        if raw_pcm.is_empty() {
            continue;
        }
        // Downmix >2ch surround PCM (5.1/7.1) to stereo so playback runs at true 1.0x speed.
        let mut pcm = if decoded_ch > 2 {
            let frame_bytes = decoded_ch * 2;
            let frames = raw_pcm.len() / frame_bytes;
            let mut stereo = Vec::with_capacity(frames * 4);
            for f_idx in 0..frames {
                let base = f_idx * frame_bytes;
                let fl = i16::from_le_bytes([raw_pcm[base], raw_pcm[base + 1]]) as i32;
                let fr = i16::from_le_bytes([raw_pcm[base + 2], raw_pcm[base + 3]]) as i32;
                let fc = if decoded_ch >= 3 {
                    i16::from_le_bytes([raw_pcm[base + 4], raw_pcm[base + 5]]) as i32
                } else {
                    0
                };
                let (sl, sr_ch) = if decoded_ch >= 6 {
                    (
                        i16::from_le_bytes([raw_pcm[base + 8], raw_pcm[base + 9]]) as i32,
                        i16::from_le_bytes([raw_pcm[base + 10], raw_pcm[base + 11]]) as i32,
                    )
                } else {
                    (0, 0)
                };
                let l = (fl + (fc * 7) / 10 + (sl * 7) / 10).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                let r = (fr + (fc * 7) / 10 + (sr_ch * 7) / 10).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                stereo.extend_from_slice(&l.to_le_bytes());
                stereo.extend_from_slice(&r.to_le_bytes());
            }
            stereo
        } else {
            raw_pcm
        };

        let mut hdr = Box::new(WAVEHDR {
            lpData: windows::core::PSTR(pcm.as_mut_ptr()),
            dwBufferLength: pcm.len() as u32,
            ..Default::default()
        });
        if waveOutPrepareHeader(hwo, hdr.as_mut(), std::mem::size_of::<WAVEHDR>() as u32) == 0 {
            if waveOutWrite(hwo, hdr.as_mut(), std::mem::size_of::<WAVEHDR>() as u32) == 0 {
                in_flight.push_back((hdr, pcm));
            } else {
                let _ = waveOutUnprepareHeader(
                    hwo,
                    hdr.as_mut(),
                    std::mem::size_of::<WAVEHDR>() as u32,
                );
            }
        }
    }

    if stop.load(Ordering::Acquire) {
        let _ = waveOutReset(hwo);
    } else {
        // Wait for remaining queued audio to finish naturally (still checking stop flag).
        while let Some((hdr, _)) = in_flight.front() {
            if stop.load(Ordering::Acquire) {
                let _ = waveOutReset(hwo);
                break;
            }
            if (hdr.dwFlags & WHDR_DONE) != 0 {
                if let Some((mut hdr, _)) = in_flight.pop_front() {
                    let _ = waveOutUnprepareHeader(
                        hwo,
                        hdr.as_mut(),
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
            } else {
                std::thread::sleep(Duration::from_millis(12));
            }
        }
    }
    // Unprepare any remaining headers before dropping buffers.
    while let Some((mut hdr, _)) = in_flight.pop_front() {
        let _ = waveOutUnprepareHeader(hwo, hdr.as_mut(), std::mem::size_of::<WAVEHDR>() as u32);
    }
}

// ---------- Decoded Preview Payload ----------

#[derive(Clone, Debug)]
pub struct ArchivePreviewData {
    pub total_entries: usize,
    pub total_files: usize,
    pub total_dirs: usize,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    pub ratio_pct: f32,
    pub entries: Vec<ArchiveEntry>,
}

pub enum QuickViewContent {
    Loading,
    CloudPlaceholder {
        provider: String,
    },
    DirectorySummary {
        item_count: usize,
        subdir_count: usize,
        sample_names: Vec<(String, bool)>,
    },
    Image {
        thumb: DecodedThumb,
        src_width: u32,
        src_height: u32,
        bit_depth: u16,
    },
    Media(MediaPreviewData),
    Code {
        ext: String,
        lines: Vec<CodeLine>,
        truncated: bool,
        total_bytes: u64,
    },
    Markdown {
        blocks: Vec<MdBlock>,
        truncated: bool,
    },
    Pdf {
        page_count: Option<u32>,
        text_lines: Vec<String>,
        poster: Option<DecodedThumb>,
    },
    Font {
        meta: FontMetadata,
        path: PathBuf,
    },
    Archive(ArchivePreviewData),
    BinaryHex {
        lines: Vec<String>,
        total_bytes: u64,
    },
    Error(String),
}

// ---------- Worker Request / Result ----------

struct QvWorkerRequest {
    gen: u64,
    path: PathBuf,
    name: String,
    ext_lower: String,
    size: u64,
    is_dir: bool,
    is_cloud_only: bool,
    cloud_provider: String,
    max_img_px: u32,
}

struct QvWorkerResult {
    gen: u64,
    content: QuickViewContent,
}

struct QvQueue {
    pending: Option<QvWorkerRequest>,
    shutdown: bool,
}

fn decode_quickview_on_worker(req: &QvWorkerRequest, latest_gen: &AtomicU64) -> QuickViewContent {
    // STRICT ZERO-HYDRATION CLOUD GUARD (double-checked on worker before any file open!).
    if req.is_cloud_only || crate::sys::mft::path_is_cloud_placeholder(&req.path) {
        return QuickViewContent::CloudPlaceholder {
            provider: if req.cloud_provider.is_empty() {
                "Cloud".to_string()
            } else {
                req.cloud_provider.clone()
            },
        };
    }

    let fmt = classify_path_format(&req.path, &req.ext_lower, req.is_dir, false);
    match fmt {
        QuickViewFormat::CloudPlaceholder => QuickViewContent::CloudPlaceholder {
            provider: req.cloud_provider.clone(),
        },
        QuickViewFormat::Directory => {
            let mut item_count = 0usize;
            let mut subdir_count = 0usize;
            let mut sample_names = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&req.path) {
                for entry in rd.flatten().take(500) {
                    item_count += 1;
                    let is_d = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    if is_d {
                        subdir_count += 1;
                    }
                    if sample_names.len() < 24 {
                        sample_names.push((entry.file_name().to_string_lossy().into_owned(), is_d));
                    }
                }
            }
            QuickViewContent::DirectorySummary {
                item_count,
                subdir_count,
                sample_names,
            }
        }
        QuickViewFormat::Image => {
            match thumbs::decode_image_preview_sync(&req.path, &req.ext_lower, req.max_img_px) {
                Some(info) => QuickViewContent::Image {
                    thumb: info.thumb,
                    src_width: info.src_width,
                    src_height: info.src_height,
                    bit_depth: info.bit_depth,
                },
                None => QuickViewContent::Error("Could not decode image preview".to_string()),
            }
        }
        QuickViewFormat::Audio | QuickViewFormat::Video => {
            let is_video = fmt == QuickViewFormat::Video;
            match decode_media_via_mf(&req.path, &req.ext_lower, is_video, req.gen, latest_gen) {
                Some(data) => QuickViewContent::Media(data),
                None => QuickViewContent::Error("Could not decode media preview".to_string()),
            }
        }
        QuickViewFormat::Code => {
            let (bytes, total_bytes, truncated) = match read_bounded_bytes(&req.path, MAX_CODE_READ_BYTES) {
                Ok(v) => v,
                Err(e) => return QuickViewContent::Error(e),
            };
            match decode_bounded_text(&bytes) {
                Some(text) => QuickViewContent::Code {
                    ext: req.ext_lower.clone(),
                    lines: tokenize_code_lines(&text, &req.ext_lower, 1200),
                    truncated,
                    total_bytes,
                },
                None => QuickViewContent::BinaryHex {
                    lines: format_hex_dump_lines(&bytes),
                    total_bytes,
                },
            }
        }
        QuickViewFormat::Markdown => {
            let (bytes, _, truncated) = match read_bounded_bytes(&req.path, MAX_CODE_READ_BYTES) {
                Ok(v) => v,
                Err(e) => return QuickViewContent::Error(e),
            };
            match decode_bounded_text(&bytes) {
                Some(text) => QuickViewContent::Markdown {
                    blocks: parse_markdown_blocks(&text, 400),
                    truncated,
                },
                None => QuickViewContent::BinaryHex {
                    lines: format_hex_dump_lines(&bytes),
                    total_bytes: req.size,
                },
            }
        }
        QuickViewFormat::Pdf => {
            let poster = thumbs::decode_shell_item_thumb(&req.path, 640);
            let (bytes, total_len, _) = match read_bounded_bytes(&req.path, MAX_PDF_READ_BYTES) {
                Ok(v) => v,
                Err(e) => return QuickViewContent::Error(e),
            };
            let mut page_count = parse_pdf_page_count(&bytes);
            if total_len > MAX_PDF_READ_BYTES as u64 {
                // Scan tail 2 MiB of large PDFs where `/Type /Pages /Count` commonly resides.
                if let Ok(mut f) = File::open(&req.path) {
                    use std::io::Seek;
                    let tail_len = (2 * 1024 * 1024u64).min(total_len);
                    if f.seek(std::io::SeekFrom::End(-(tail_len as i64))).is_ok() {
                        let mut tail = vec![0u8; tail_len as usize];
                        if let Ok(n) = f.read(&mut tail) {
                            tail.truncate(n);
                            if let Some(tail_cnt) = parse_pdf_page_count(&tail) {
                                page_count = Some(page_count.map_or(tail_cnt, |c| c.max(tail_cnt)));
                            }
                        }
                    }
                }
            }
            let extracted = crate::sys::safeupd::pdf_text(&bytes);
            let text_lines: Vec<String> = extracted
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(400)
                .map(ToString::to_string)
                .collect();
            QuickViewContent::Pdf {
                page_count,
                text_lines,
                poster,
            }
        }
        QuickViewFormat::Font => {
            let (bytes, _, _) = match read_bounded_bytes(&req.path, MAX_FONT_READ_BYTES) {
                Ok(v) => v,
                Err(e) => return QuickViewContent::Error(e),
            };
            let stem = req
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| req.name.clone());
            let meta = parse_font_metadata(&bytes, &stem);
            QuickViewContent::Font {
                meta,
                path: req.path.clone(),
            }
        }
        QuickViewFormat::Archive => match archive::list_archive_entries(&req.path) {
            Ok(all) => {
                let total_entries = all.len();
                let mut total_files = 0usize;
                let mut total_dirs = 0usize;
                let mut uncompressed_bytes = 0u64;
                for e in &all {
                    if e.is_dir {
                        total_dirs += 1;
                    } else {
                        total_files += 1;
                        uncompressed_bytes = uncompressed_bytes.saturating_add(e.uncompressed_size);
                    }
                }
                let compressed_bytes = std::fs::metadata(&req.path).map(|m| m.len()).unwrap_or(req.size);
                let ratio_pct = if uncompressed_bytes > 0 && compressed_bytes <= uncompressed_bytes {
                    ((1.0 - (compressed_bytes as f64 / uncompressed_bytes as f64)) * 100.0)
                        .clamp(0.0, 100.0) as f32
                } else {
                    0.0
                };
                let entries = all.into_iter().take(MAX_ARCHIVE_PREVIEW_ROWS).collect();
                QuickViewContent::Archive(ArchivePreviewData {
                    total_entries,
                    total_files,
                    total_dirs,
                    uncompressed_bytes,
                    compressed_bytes,
                    ratio_pct,
                    entries,
                })
            }
            Err(e) => QuickViewContent::Error(format!("Archive read failed: {e}")),
        },
        QuickViewFormat::BinaryHex => {
            let (bytes, total_bytes, _) = match read_bounded_bytes(&req.path, MAX_HEX_BYTES) {
                Ok(v) => v,
                Err(e) => return QuickViewContent::Error(e),
            };
            // If unknown extension is actually clean UTF-8 text without NULs, display as code/text!
            if !bytes.is_empty()
                && bytes.iter().all(|&b| b >= 0x20 || matches!(b, b'\t' | b'\r' | b'\n'))
            {
                if let Some(text) = decode_bounded_text(&bytes) {
                    return QuickViewContent::Code {
                        ext: "txt".to_string(),
                        lines: tokenize_code_lines(&text, "txt", 400),
                        truncated: total_bytes > bytes.len() as u64,
                        total_bytes,
                    };
                }
            }
            QuickViewContent::BinaryHex {
                lines: format_hex_dump_lines(&bytes),
                total_bytes,
            }
        }
    }
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> Result<(Vec<u8>, u64, bool), String> {
    let f = File::open(path).map_err(|e| format!("Cannot open file: {e}"))?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let cap = (total as usize).min(max_bytes);
    let mut buf = Vec::with_capacity(cap);
    let _ = f.take(max_bytes as u64).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let truncated = total > buf.len() as u64;
    Ok((buf, total, truncated))
}

// ---------- QuickView Engine & State ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QuickViewMode {
    Closed,
    FullModal,
    HoverCard { anchor_x: f32, anchor_y: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QvHit {
    Backdrop,
    CardBody,
    CloseBtn,
    ZoomToggle,
    AudioPlayStop,
    OpenExternal,
    CloudDownload,
    ArchiveBrowse,
    ArchiveExtract,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct QvLayout {
    pub card: Rect,
    pub close_btn: Rect,
    pub zoom_btn: Rect,
    pub play_btn: Rect,
    pub open_btn: Rect,
    pub cloud_download_btn: Rect,
    pub archive_browse_btn: Rect,
    pub archive_extract_btn: Rect,
    pub body: Rect,
}

pub struct HoverCandidate {
    pub pane_idx: usize,
    pub entry_idx: usize,
    pub path: PathBuf,
    pub anchor_x: f32,
    pub anchor_y: f32,
}

pub struct QuickViewEngine {
    pub mode: QuickViewMode,
    pub target_path: PathBuf,
    pub target_name: String,
    pub target_ext: String,
    pub target_size: u64,
    pub target_mtime: u64,
    pub target_is_dir: bool,
    pub target_is_cloud_only: bool,
    pub target_cloud_provider: String,
    pub content: QuickViewContent,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub zoom_1_to_1: bool,
    pub last_layout: QvLayout,
    pub hover_candidate: Option<HoverCandidate>,

    // GPU bitmap cache (for image / video poster / PDF poster).
    gpu_bitmap: Option<ID2D1Bitmap>,
    gpu_bitmap_gen: u64,
    last_rt_ptr: usize,

    // Private font RAII registration for currently viewed font file.
    private_font: Option<(u64, PrivateFontGuard)>,

    // Explicit user-triggered audio preview player.
    audio_player: QvAudioPlayer,

    // Worker coordination.
    hwnd_raw: usize,
    ready_msg: u32,
    latest_gen: Arc<AtomicU64>,
    current_gen: u64,
    queue: Arc<(Mutex<QvQueue>, Condvar)>,
    result_slot: Arc<Mutex<Option<QvWorkerResult>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl QuickViewEngine {
    pub fn new(hwnd: HWND, ready_msg: u32) -> Self {
        let latest_gen = Arc::new(AtomicU64::new(0));
        let queue = Arc::new((
            Mutex::new(QvQueue {
                pending: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let result_slot: Arc<Mutex<Option<QvWorkerResult>>> = Arc::new(Mutex::new(None));

        let hwnd_raw = hwnd.0 as usize;
        let q_c = Arc::clone(&queue);
        let gen_c = Arc::clone(&latest_gen);
        let res_c = Arc::clone(&result_slot);

        let worker = std::thread::Builder::new()
            .name("prisma-files-quickview".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                    loop {
                        let req = {
                            let (lock, cv) = &*q_c;
                            let mut g = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => break,
                            };
                            while g.pending.is_none() && !g.shutdown {
                                g = match cv.wait(g) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if g.shutdown {
                                break;
                            }
                            g.pending.take()
                        };
                        let Some(req) = req else { continue };
                        if gen_c.load(Ordering::Acquire) != req.gen {
                            continue;
                        }
                        let content = decode_quickview_on_worker(&req, &gen_c);
                        if gen_c.load(Ordering::Acquire) != req.gen {
                            continue;
                        }
                        if let Ok(mut slot) = res_c.lock() {
                            *slot = Some(QvWorkerResult {
                                gen: req.gen,
                                content,
                            });
                        }
                        if hwnd_raw != 0 {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                ready_msg,
                                WPARAM(req.gen as usize),
                                LPARAM(0),
                            );
                        }
                    }
                    if com_ok {
                        CoUninitialize();
                    }
                }
            })
            .ok();

        Self {
            mode: QuickViewMode::Closed,
            target_path: PathBuf::new(),
            target_name: String::new(),
            target_ext: String::new(),
            target_size: 0,
            target_mtime: 0,
            target_is_dir: false,
            target_is_cloud_only: false,
            target_cloud_provider: String::new(),
            content: QuickViewContent::Loading,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            zoom_1_to_1: false,
            last_layout: QvLayout::default(),
            hover_candidate: None,
            gpu_bitmap: None,
            gpu_bitmap_gen: 0,
            last_rt_ptr: 0,
            private_font: None,
            audio_player: QvAudioPlayer::new(),
            hwnd_raw,
            ready_msg,
            latest_gen,
            current_gen: 0,
            queue,
            result_slot,
            worker,
        }
    }

    pub fn is_open(&self) -> bool {
        self.mode != QuickViewMode::Closed
    }

    pub fn is_modal(&self) -> bool {
        self.mode == QuickViewMode::FullModal
    }

    pub fn is_hover_card(&self) -> bool {
        matches!(self.mode, QuickViewMode::HoverCard { .. })
    }

    pub fn is_audio_playing(&self) -> bool {
        self.audio_player.is_playing()
    }

    pub fn clear_gpu_bitmaps(&mut self) {
        self.gpu_bitmap = None;
        self.gpu_bitmap_gen = 0;
        self.last_rt_ptr = 0;
    }

    pub fn close(&mut self) {
        self.audio_player.stop();
        self.private_font = None;
        self.gpu_bitmap = None;
        self.gpu_bitmap_gen = 0;
        self.mode = QuickViewMode::Closed;
        self.scroll_y = 0.0;
        self.max_scroll_y = 0.0;
        self.zoom_1_to_1 = false;
        self.latest_gen.fetch_add(1, Ordering::AcqRel);
    }

    pub fn close_hover_only(&mut self) -> bool {
        if self.is_hover_card() {
            self.close();
            true
        } else {
            false
        }
    }

    pub fn open_for_entry(&mut self, entry: &FsEntry, mode: QuickViewMode) {
        self.audio_player.stop();
        self.private_font = None;
        self.gpu_bitmap = None;
        self.gpu_bitmap_gen = 0;
        self.scroll_y = 0.0;
        self.max_scroll_y = 0.0;
        self.zoom_1_to_1 = false;

        self.mode = mode;
        self.target_path = entry.full_path.clone();
        self.target_name = entry.name.clone();
        self.target_ext = entry.ext_lower.clone();
        self.target_size = entry.size;
        self.target_mtime = entry.mtime_unix;
        self.target_is_dir = entry.is_dir;
        self.target_is_cloud_only = entry.is_cloud_only();
        self.target_cloud_provider = entry.cloud_badge.group_label().to_string();

        let next_gen = self.latest_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.current_gen = next_gen;

        // Immediate UI-thread Zero-Hydration Cloud Guard (0 ms, never wakes worker!).
        if self.target_is_cloud_only {
            self.content = QuickViewContent::CloudPlaceholder {
                provider: self.target_cloud_provider.clone(),
            };
            return;
        }

        // Reject virtual paths (`virtual://`, `archive://`, `mtp://`) cleanly without OS disk reads.
        let p_str = entry.full_path.to_string_lossy();
        if p_str.starts_with("virtual://")
            || p_str.starts_with("archive://")
            || p_str.starts_with("mtp://")
        {
            self.content = QuickViewContent::Error(
                "QuickView preview is available for local and network filesystem items".to_string(),
            );
            return;
        }

        self.content = QuickViewContent::Loading;
        let max_img_px = if matches!(mode, QuickViewMode::HoverCard { .. }) {
            640
        } else {
            1600
        };
        let (lock, cv) = &*self.queue;
        if let Ok(mut g) = lock.lock() {
            g.pending = Some(QvWorkerRequest {
                gen: next_gen,
                path: entry.full_path.clone(),
                name: entry.name.clone(),
                ext_lower: entry.ext_lower.clone(),
                size: entry.size,
                is_dir: entry.is_dir,
                is_cloud_only: false,
                cloud_provider: self.target_cloud_provider.clone(),
                max_img_px,
            });
            cv.notify_one();
        }
    }

    /// Drains any completed background decode for the current generation. Returns `true` if updated.
    pub fn drain_ready(&mut self) -> bool {
        let taken = self.result_slot.lock().ok().and_then(|mut g| g.take());
        let Some(res) = taken else {
            return false;
        };
        if res.gen != self.current_gen || !self.is_open() {
            return false;
        }
        self.gpu_bitmap = None;
        self.gpu_bitmap_gen = 0;
        self.scroll_y = 0.0;
        // If Font preview arrived, register private process-only font handle cleanly on UI thread.
        if let QuickViewContent::Font { ref path, .. } = res.content {
            self.private_font = Some((res.gen, PrivateFontGuard::register(path)));
        } else {
            self.private_font = None;
        }
        self.content = res.content;
        true
    }

    pub fn toggle_audio_playback(&mut self) {
        if self.audio_player.is_playing() {
            self.audio_player.stop();
        } else if !self.target_is_cloud_only && !self.target_is_dir {
            self.audio_player.start(
                self.target_path.clone(),
                HWND(self.hwnd_raw as *mut c_void),
                self.ready_msg,
            );
        }
    }

    pub fn scroll_by(&mut self, delta_dip: f32) -> bool {
        let next = (self.scroll_y + delta_dip).clamp(0.0, self.max_scroll_y.max(0.0));
        if (next - self.scroll_y).abs() > 0.25 {
            self.scroll_y = next;
            true
        } else {
            false
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<QvHit> {
        if !self.is_open() {
            return None;
        }
        let l = &self.last_layout;
        if l.close_btn.w > 0.0 && l.close_btn.contains(x, y) {
            return Some(QvHit::CloseBtn);
        }
        if l.zoom_btn.w > 0.0 && l.zoom_btn.contains(x, y) {
            return Some(QvHit::ZoomToggle);
        }
        if l.play_btn.w > 0.0 && l.play_btn.contains(x, y) {
            return Some(QvHit::AudioPlayStop);
        }
        if l.open_btn.w > 0.0 && l.open_btn.contains(x, y) {
            return Some(QvHit::OpenExternal);
        }
        if l.cloud_download_btn.w > 0.0 && l.cloud_download_btn.contains(x, y) {
            return Some(QvHit::CloudDownload);
        }
        if l.body.contains(x, y) {
            if l.archive_browse_btn.w > 0.0 && l.archive_browse_btn.contains(x, y) {
                return Some(QvHit::ArchiveBrowse);
            }
            if l.archive_extract_btn.w > 0.0 && l.archive_extract_btn.contains(x, y) {
                return Some(QvHit::ArchiveExtract);
            }
        }
        if l.card.contains(x, y) {
            return Some(QvHit::CardBody);
        }
        if self.is_modal() {
            return Some(QvHit::Backdrop);
        }
        None
    }

    /// Computes magnetic card placement clamped strictly inside the window viewport.
    pub fn compute_card_rect(&self, win_w: f32, win_h: f32) -> Rect {
        match self.mode {
            QuickViewMode::Closed => Rect::default(),
            QuickViewMode::FullModal => {
                let cw = (win_w * 0.78).clamp(520.0, 1080.0).min((win_w - 32.0).max(280.0));
                let ch = (win_h * 0.80).clamp(380.0, 780.0).min((win_h - 32.0).max(240.0));
                rect((win_w - cw) * 0.5, (win_h - ch) * 0.5, cw, ch)
            }
            QuickViewMode::HoverCard { anchor_x, anchor_y } => {
                let cw = 368.0f32.min((win_w - 24.0).max(240.0));
                let ch = 268.0f32.min((win_h - 24.0).max(180.0));
                let pad = 14.0;
                // Prefer placing right of cursor; flip left if clipped.
                let mut x = anchor_x + 18.0;
                if x + cw > win_w - pad {
                    x = (anchor_x - cw - 18.0).max(pad);
                }
                let mut y = anchor_y - ch * 0.35;
                if y + ch > win_h - pad - 28.0 {
                    y = win_h - pad - 28.0 - ch;
                }
                if y < pad + 40.0 {
                    y = pad + 40.0;
                }
                rect(x.clamp(pad, (win_w - cw - pad).max(pad)), y, cw, ch)
            }
        }
    }

    /// Renders either the full `Space` QuickView modal or the compact Hover preview card.
    pub fn draw(
        &mut self,
        canvas: &Canvas,
        win_w: f32,
        win_h: f32,
        pal: &ResolvedShellPalette,
        hover_hit: Option<QvHit>,
    ) {
        if !self.is_open() {
            return;
        }
        // Handle render target recreation cleanly.
        let rt_ptr = canvas.rt.as_raw() as usize;
        if self.last_rt_ptr != 0 && self.last_rt_ptr != rt_ptr {
            self.clear_gpu_bitmaps();
        }
        self.last_rt_ptr = rt_ptr;

        let card = self.compute_card_rect(win_w, win_h);
        let is_hover_card = self.is_hover_card();
        let mut lay = QvLayout {
            card,
            ..Default::default()
        };

        if !is_hover_card {
            // Subtle smoked backdrop dimming the file pane underneath.
            canvas.fill(
                rect(0.0, 0.0, win_w, win_h),
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.46 },
            );
        }

        // Card shadow + frosted surface + 1px accent/border frame.
        canvas.round(
            rect(card.x + 2.0, card.y + 6.0, card.w, card.h),
            12.0,
            Color { r: 0.0, g: 0.0, b: 0.0, a: 0.32 },
        );
        canvas.round(card, 11.0, pal.surface.alpha(0.98));
        canvas.round_line(card, 11.0, pal.border.alpha(0.95), 1.0);

        // Header bar.
        let hdr_h = if is_hover_card { 34.0 } else { 44.0 };
        let hdr = rect(card.x, card.y, card.w, hdr_h);
        canvas.line(card.x + 1.0, hdr.bottom(), card.right() - 1.0, hdr.bottom(), pal.border.alpha(0.65), 1.0);

        let mut right_cursor = card.right() - 10.0;
        if !is_hover_card {
            // Close button (`Esc` / `Space`).
            let close_r = rect(right_cursor - 26.0, card.y + 9.0, 26.0, 26.0);
            lay.close_btn = close_r;
            if hover_hit == Some(QvHit::CloseBtn) {
                canvas.round(close_r, 6.0, pal.card_hover);
            }
            canvas.text_raw(close_r, "✕", 12.0, pal.text2, Align::Center, Weight::Semibold);
            right_cursor = close_r.x - 8.0;

            // Open External button.
            if !self.target_is_cloud_only {
                let open_r = rect(right_cursor - 68.0, card.y + 9.0, 68.0, 26.0);
                lay.open_btn = open_r;
                draw_qv_pill_btn(
                    canvas,
                    open_r,
                    "Open",
                    false,
                    hover_hit == Some(QvHit::OpenExternal),
                    pal,
                );
                right_cursor = open_r.x - 6.0;
            }

            // Format-specific header controls (`1:1 / Fit` for images, `Play / Stop` for audio/video).
            match &self.content {
                QuickViewContent::Image { .. } => {
                    let zr = rect(right_cursor - 62.0, card.y + 9.0, 62.0, 26.0);
                    lay.zoom_btn = zr;
                    draw_qv_pill_btn(
                        canvas,
                        zr,
                        if self.zoom_1_to_1 { "Fit" } else { "1:1" },
                        self.zoom_1_to_1,
                        hover_hit == Some(QvHit::ZoomToggle),
                        pal,
                    );
                    right_cursor = zr.x - 6.0;
                }
                QuickViewContent::Media(_) => {
                    let pr = rect(right_cursor - 74.0, card.y + 9.0, 74.0, 26.0);
                    lay.play_btn = pr;
                    let playing = self.audio_player.is_playing();
                    draw_qv_pill_btn(
                        canvas,
                        pr,
                        if playing { "■ Stop" } else { "▶ Play" },
                        playing,
                        hover_hit == Some(QvHit::AudioPlayStop),
                        pal,
                    );
                    right_cursor = pr.x - 6.0;
                }
                _ => {}
            }
        }

        // Header title & HDR10 / format badge pill.
        let mut title_x = card.x + 14.0;
        if let QuickViewContent::Image { thumb, .. } = &self.content {
            if thumb.is_hdr {
                let pill = rect(title_x, card.y + (hdr_h - 20.0) * 0.5, 52.0, 20.0);
                canvas.round(pill, 5.0, pal.accent.alpha(0.24));
                canvas.round_line(pill, 5.0, pal.accent.alpha(0.85), 1.0);
                canvas.text_raw(pill, "HDR10", 10.5, pal.accent, Align::Center, Weight::Semibold);
                title_x = pill.right() + 8.0;
            }
        }
        let title_w = (right_cursor - title_x - 8.0).max(60.0);
        canvas.text_raw(
            rect(title_x, card.y, title_w, hdr_h),
            &self.target_name,
            if is_hover_card { 12.5 } else { 14.0 },
            pal.text,
            Align::Left,
            Weight::Semibold,
        );

        // Footer metadata strip (only in Full Modal, or compact 22px footer in HoverCard).
        let footer_h = if is_hover_card { 24.0 } else { 30.0 };
        let footer = rect(card.x, card.bottom() - footer_h, card.w, footer_h);
        canvas.line(card.x + 1.0, footer.y, card.right() - 1.0, footer.y, pal.border.alpha(0.55), 1.0);

        let body = rect(
            card.x + 12.0,
            hdr.bottom() + 8.0,
            (card.w - 24.0).max(40.0),
            (footer.y - hdr.bottom() - 16.0).max(40.0),
        );
        lay.body = body;

        // Lazily upload GPU bitmap when content carries a DecodedThumb (image / video poster / PDF poster).
        let maybe_thumb: Option<&DecodedThumb> = match &self.content {
            QuickViewContent::Image { thumb, .. } => Some(thumb),
            QuickViewContent::Media(m) => m.poster.as_ref(),
            QuickViewContent::Pdf { poster, .. } => poster.as_ref(),
            _ => None,
        };
        if let Some(t) = maybe_thumb {
            if self.gpu_bitmap.is_none() || self.gpu_bitmap_gen != self.current_gen {
                self.gpu_bitmap = canvas.bitmap(t.width, t.height, &t.pbgra);
                self.gpu_bitmap_gen = self.current_gen;
            }
        }

        // Draw content body.
        canvas.push_clip(body);
        let mut content_h = body.h;
        let footer_meta = match &self.content {
            QuickViewContent::Loading => {
                canvas.text_raw(body, "Loading preview…", 13.0, pal.muted, Align::Center, Weight::Regular);
                format!(
                    "{}  ·  {}",
                    format_size(self.target_size),
                    format_unix_time(self.target_mtime)
                )
            }
            QuickViewContent::Error(msg) => {
                canvas.text_wrap_raw(
                    body.inset(12.0),
                    msg,
                    12.5,
                    pal.muted,
                    Weight::Regular,
                );
                format!(
                    "{}  ·  {}",
                    format_size(self.target_size),
                    format_unix_time(self.target_mtime)
                )
            }
            QuickViewContent::CloudPlaceholder { provider } => {
                let cx = body.x + body.w * 0.5;
                let cy = body.y + body.h * 0.36;
                let badge_r = rect(cx - 88.0, cy - 36.0, 176.0, 24.0);
                canvas.round(badge_r, 12.0, pal.accent.alpha(0.18));
                canvas.round_line(badge_r, 12.0, pal.accent.alpha(0.65), 1.0);
                canvas.text_raw(
                    badge_r,
                    &format!("☁  {provider} · Cloud-only"),
                    11.5,
                    pal.accent,
                    Align::Center,
                    Weight::Semibold,
                );
                canvas.text_raw(
                    rect(body.x + 16.0, cy + 2.0, (body.w - 32.0).max(40.0), 22.0),
                    "Zero-Hydration Guard active — file bytes not downloaded",
                    12.5,
                    pal.text,
                    Align::Center,
                    Weight::Semibold,
                );
                canvas.text_raw(
                    rect(body.x + 16.0, cy + 28.0, (body.w - 32.0).max(40.0), 20.0),
                    &format!(
                        "Cloud size: {}  ·  Modified: {}",
                        format_size(self.target_size),
                        format_unix_time(self.target_mtime)
                    ),
                    11.5,
                    pal.text2,
                    Align::Center,
                    Weight::Regular,
                );
                if !is_hover_card {
                    let btn = rect(cx - 82.0, cy + 62.0, 164.0, 32.0);
                    lay.cloud_download_btn = btn;
                    draw_qv_pill_btn(
                        canvas,
                        btn,
                        "Open & download",
                        true,
                        hover_hit == Some(QvHit::CloudDownload),
                        pal,
                    );
                }
                format!("{provider} Cloud Placeholder  ·  Zero-Hydration")
            }
            QuickViewContent::DirectorySummary {
                item_count,
                subdir_count,
                sample_names,
            } => {
                let mut y = body.y + 4.0 - self.scroll_y;
                canvas.text_raw(
                    rect(body.x, y, body.w, 22.0),
                    &format!("Folder  ·  {item_count} item(s) ({subdir_count} subfolder(s))"),
                    12.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
                y += 28.0;
                for (name, is_d) in sample_names {
                    let r = rect(body.x + 4.0, y, body.w - 8.0, 22.0);
                    if r.bottom() >= body.y && r.y <= body.bottom() {
                        canvas.text_raw(
                            r,
                            &format!("{}  {name}", if *is_d { "▸" } else { "·" }),
                            12.0,
                            if *is_d { pal.accent } else { pal.text },
                            Align::Left,
                            if *is_d { Weight::Semibold } else { Weight::Regular },
                        );
                    }
                    y += 23.0;
                }
                content_h = (y + self.scroll_y) - body.y;
                format!("Directory  ·  {item_count} items")
            }
            QuickViewContent::Image {
                thumb,
                src_width,
                src_height,
                bit_depth,
            } => {
                if let Some(ref bmp) = self.gpu_bitmap {
                    let (dw, dh) = if self.zoom_1_to_1 && !is_hover_card {
                        (thumb.width as f32, thumb.height as f32)
                    } else {
                        let sx = body.w / (thumb.width.max(1) as f32);
                        let sy = body.h / (thumb.height.max(1) as f32);
                        let k = sx.min(sy).min(1.0);
                        (thumb.width as f32 * k, thumb.height as f32 * k)
                    };
                    let dst = rect(
                        body.x + (body.w - dw) * 0.5,
                        body.y + (body.h - dh) * 0.5,
                        dw,
                        dh,
                    );
                    // Subtle checkerboard behind transparent formats (PNG/SVG/ICO/WebP).
                    if matches!(self.target_ext.as_str(), "png" | "svg" | "ico" | "webp" | "gif") {
                        draw_subtle_checker(canvas, dst, pal);
                    }
                    canvas.draw_bitmap(bmp, dst);
                    canvas.round_line(dst, 2.0, pal.border.alpha(0.45), 1.0);
                }
                format!(
                    "{src_width} × {src_height} px  ·  {bit_depth}-bit{}  ·  {}",
                    if thumb.is_hdr { " HDR10 scRGB" } else { " SDR" },
                    format_size(self.target_size)
                )
            }
            QuickViewContent::Media(media) => {
                let mut top_y = body.y;
                if media.is_video {
                    if let Some(ref bmp) = self.gpu_bitmap {
                        let poster_h = (body.h * 0.56).clamp(96.0, 340.0);
                        let sx = body.w / (bmp_dim_w(media).max(1) as f32);
                        let sy = poster_h / (bmp_dim_h(media).max(1) as f32);
                        let k = sx.min(sy).min(1.0);
                        let pw = bmp_dim_w(media) as f32 * k;
                        let ph = bmp_dim_h(media) as f32 * k;
                        let pr = rect(body.x + (body.w - pw) * 0.5, top_y, pw, ph);
                        canvas.draw_bitmap(bmp, pr);
                        canvas.round_line(pr, 4.0, pal.border.alpha(0.55), 1.0);
                        top_y = pr.bottom() + 12.0;
                    }
                }
                let wave_h = (body.bottom() - top_y - 34.0).clamp(64.0, 220.0);
                let wave_r = rect(body.x + 8.0, top_y, (body.w - 16.0).max(80.0), wave_h);
                draw_harmonic_waveform(canvas, wave_r, &media.buckets, pal);

                // Metadata strip below waveform.
                let meta_y = wave_r.bottom() + 8.0;
                let dur = format_duration_ms(media.duration_ms);
                let sr_str = if media.sample_rate > 0 {
                    format!("{:.1} kHz · {} ch", media.sample_rate as f32 / 1000.0, media.channels)
                } else {
                    "No audio stream".to_string()
                };
                let vid_str = media
                    .video_dims
                    .map(|(w, h)| format!("  ·  {w}×{h}"))
                    .unwrap_or_default();
                let line = format!("{}  ·  {dur}  ·  {sr_str}{vid_str}", media.codec);
                canvas.text_raw(
                    rect(body.x + 8.0, meta_y, (body.w - 16.0).max(80.0), 22.0),
                    &line,
                    11.5,
                    pal.text2,
                    Align::Center,
                    Weight::Semibold,
                );
                format!(
                    "{}  ·  {dur}  ·  {}",
                    media.codec,
                    format_size(self.target_size)
                )
            }
            QuickViewContent::Code {
                ext,
                lines,
                truncated,
                total_bytes,
            } => {
                let line_h = if is_hover_card { 15.5 } else { 18.0 };
                let font_sz = if is_hover_card { 10.5 } else { 12.0 };
                let gutter_w = if is_hover_card { 34.0 } else { 48.0 };
                content_h = lines.len() as f32 * line_h + 16.0;
                draw_code_lines_d2d(
                    canvas,
                    body,
                    lines,
                    self.scroll_y,
                    line_h,
                    font_sz,
                    gutter_w,
                    pal,
                );
                format!(
                    "{}  ·  {} lines{}  ·  {}",
                    ext.to_ascii_uppercase(),
                    lines.len(),
                    if *truncated { " (128 KiB preview)" } else { "" },
                    format_size(*total_bytes)
                )
            }
            QuickViewContent::Markdown { blocks, truncated } => {
                content_h = draw_markdown_d2d(canvas, body, blocks, self.scroll_y, is_hover_card, pal);
                format!(
                    "Markdown  ·  {} blocks{}  ·  {}",
                    blocks.len(),
                    if *truncated { " (128 KiB preview)" } else { "" },
                    format_size(self.target_size)
                )
            }
            QuickViewContent::Pdf {
                page_count,
                text_lines,
                ..
            } => {
                let mut y = body.y - self.scroll_y;
                if let Some(ref bmp) = self.gpu_bitmap {
                    let ph: f32 = if is_hover_card { 120.0 } else { 220.0 };
                    let pw = (ph * 0.77).min(body.w - 20.0);
                    let pr = rect(body.x + (body.w - pw) * 0.5, y + 4.0, pw, ph);
                    if pr.bottom() >= body.y && pr.y <= body.bottom() {
                        canvas.draw_bitmap(bmp, pr);
                        canvas.round_line(pr, 4.0, pal.border.alpha(0.65), 1.0);
                    }
                    y += ph + 16.0;
                }
                if text_lines.is_empty() {
                    canvas.text_raw(
                        rect(body.x + 8.0, y, body.w - 16.0, 24.0),
                        "No embedded extractable text stream (scanned or compressed object stream PDF)",
                        11.5,
                        pal.muted,
                        Align::Center,
                        Weight::Regular,
                    );
                    y += 28.0;
                } else {
                    for line in text_lines {
                        let r = rect(body.x + 8.0, y, (body.w - 16.0).max(40.0), 19.0);
                        if r.bottom() >= body.y && r.y <= body.bottom() {
                            canvas.text_raw(r, line, 12.0, pal.text, Align::Left, Weight::Regular);
                        }
                        y += 19.5;
                    }
                }
                content_h = (y + self.scroll_y) - body.y + 12.0;
                match page_count {
                    Some(n) => format!("PDF Document  ·  {n} page(s)  ·  {}", format_size(self.target_size)),
                    None => format!("PDF Document  ·  {}", format_size(self.target_size)),
                }
            }
            QuickViewContent::Font { meta, .. } => {
                let coll = self
                    .private_font
                    .as_ref()
                    .and_then(|(_, g)| g.dwrite_collection.as_ref());
                content_h = draw_font_waterfall_d2d(
                    canvas,
                    body,
                    meta,
                    coll,
                    self.scroll_y,
                    is_hover_card,
                    pal,
                );
                format!(
                    "{}  ·  {} ({})  ·  {} glyphs",
                    meta.format_label, meta.family, meta.subfamily, meta.num_glyphs
                )
            }
            QuickViewContent::Archive(arc) => {
                let mut y = body.y + 2.0 - self.scroll_y;
                // Summary bar + action buttons.
                let sum_r = rect(body.x, y, body.w, 34.0);
                if sum_r.bottom() >= body.y && sum_r.y <= body.bottom() {
                    canvas.round(sum_r, 6.0, pal.card);
                    canvas.text_raw(
                        rect(sum_r.x + 10.0, sum_r.y, (sum_r.w - 20.0).max(40.0), 34.0),
                        &format!(
                            "{} entries ({} files, {} dirs)  ·  {} → {} ({:.0}% saved)",
                            arc.total_entries,
                            arc.total_files,
                            arc.total_dirs,
                            format_size(arc.uncompressed_bytes),
                            format_size(arc.compressed_bytes),
                            arc.ratio_pct
                        ),
                        11.5,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                }
                y += 42.0;

                if !is_hover_card {
                    let b1 = rect(body.x, y, 206.0, 28.0);
                    let b2 = rect(b1.right() + 8.0, y, 108.0, 28.0);
                    if b1.bottom() > body.y && b1.y < body.bottom() {
                        let vis_top = b1.y.max(body.y);
                        let vis_bot = b1.bottom().min(body.bottom());
                        let vis_h = (vis_bot - vis_top).max(0.0);
                        lay.archive_browse_btn = rect(b1.x, vis_top, b1.w, vis_h);
                        lay.archive_extract_btn = rect(b2.x, vis_top, b2.w, vis_h);
                    }
                    draw_qv_pill_btn(
                        canvas,
                        b1,
                        "Browse inside archive (Enter)",
                        true,
                        hover_hit == Some(QvHit::ArchiveBrowse),
                        pal,
                    );
                    draw_qv_pill_btn(
                        canvas,
                        b2,
                        "Extract here",
                        false,
                        hover_hit == Some(QvHit::ArchiveExtract),
                        pal,
                    );
                    y += 38.0;
                }

                for e in &arc.entries {
                    let row = rect(body.x, y, body.w, 22.0);
                    if row.bottom() >= body.y && row.y <= body.bottom() {
                        let prefix = if e.is_dir { "▸ " } else { "· " };
                        canvas.text_raw(
                            rect(row.x + 4.0, row.y, (row.w - 92.0).max(40.0), 22.0),
                            &format!("{prefix}{}", e.rel_path),
                            11.5,
                            if e.is_dir { pal.accent } else { pal.text },
                            Align::Left,
                            if e.is_dir { Weight::Semibold } else { Weight::Regular },
                        );
                        if !e.is_dir {
                            canvas.text_raw(
                                rect(row.right() - 84.0, row.y, 80.0, 22.0),
                                &format_size(e.uncompressed_size),
                                11.0,
                                pal.muted,
                                Align::Right,
                                Weight::Regular,
                            );
                        }
                    }
                    y += 22.5;
                }
                if arc.total_entries > arc.entries.len() {
                    let more_r = rect(body.x + 4.0, y + 4.0, body.w - 8.0, 20.0);
                    canvas.text_raw(
                        more_r,
                        &format!("… and {} more entries", arc.total_entries - arc.entries.len()),
                        11.0,
                        pal.muted,
                        Align::Left,
                        Weight::Regular,
                    );
                    y += 26.0;
                }
                content_h = (y + self.scroll_y) - body.y + 8.0;
                format!(
                    "Archive  ·  {} entries  ·  {:.0}% compressed",
                    arc.total_entries, arc.ratio_pct
                )
            }
            QuickViewContent::BinaryHex { lines, total_bytes } => {
                let line_h = if is_hover_card { 15.0 } else { 17.5 };
                let font_sz = if is_hover_card { 10.0 } else { 11.5 };
                content_h = lines.len() as f32 * line_h + 12.0;
                draw_mono_plain_lines_d2d(canvas, body, lines, self.scroll_y, line_h, font_sz, pal);
                format!("Binary Inspector  ·  {}", format_size(*total_bytes))
            }
        };
        canvas.pop_clip();

        self.max_scroll_y = (content_h - body.h).max(0.0);
        if self.scroll_y > self.max_scroll_y {
            self.scroll_y = self.max_scroll_y;
        }

        // Subtle scrollbar thumb when scrollable.
        if self.max_scroll_y > 1.0 && !is_hover_card {
            let track_h = body.h;
            let ratio = (body.h / content_h.max(1.0)).clamp(0.08, 1.0);
            let thumb_h = (track_h * ratio).max(24.0);
            let frac = self.scroll_y / self.max_scroll_y;
            let ty = body.y + frac * (track_h - thumb_h);
            canvas.round(
                rect(card.right() - 7.0, ty, 4.0, thumb_h),
                2.0,
                pal.muted.alpha(0.55),
            );
        }

        // Footer text.
        canvas.text_raw(
            rect(footer.x + 12.0, footer.y, (footer.w - 190.0).max(100.0), footer.h),
            &footer_meta,
            11.0,
            pal.text2,
            Align::Left,
            Weight::Regular,
        );
        if !is_hover_card {
            canvas.text_raw(
                rect(footer.right() - 180.0, footer.y, 168.0, footer.h),
                "↑↓←→ Step  ·  Space / Esc Close",
                10.5,
                pal.muted,
                Align::Right,
                Weight::Regular,
            );
        }

        self.last_layout = lay;
    }
}

impl Drop for QuickViewEngine {
    fn drop(&mut self) {
        self.audio_player.stop();
        self.private_font = None;
        self.clear_gpu_bitmaps();
        clear_qv_dwrite_caches();
        let (lock, cv) = &*self.queue;
        if let Ok(mut g) = lock.lock() {
            g.shutdown = true;
            g.pending = None;
            cv.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

// ---------- Direct2D / DirectWrite Rendering Helpers ----------

fn bmp_dim_w(m: &MediaPreviewData) -> u32 {
    m.poster.as_ref().map_or(320, |p| p.width)
}

fn bmp_dim_h(m: &MediaPreviewData) -> u32 {
    m.poster.as_ref().map_or(180, |p| p.height)
}

pub fn format_duration_ms(ms: u64) -> String {
    let total_s = ms / 1000;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn draw_qv_pill_btn(
    canvas: &Canvas,
    r: Rect,
    label: &str,
    accent: bool,
    hovered: bool,
    pal: &ResolvedShellPalette,
) {
    let bg = if accent {
        if hovered {
            pal.accent.alpha(0.38)
        } else {
            pal.accent.alpha(0.24)
        }
    } else if hovered {
        pal.card_hover
    } else {
        pal.card
    };
    let bd = if accent {
        pal.accent.alpha(0.75)
    } else {
        pal.border.alpha(0.85)
    };
    canvas.round(r, 6.0, bg);
    canvas.round_line(r, 6.0, bd, 1.0);
    canvas.text_raw(
        r,
        label,
        11.5,
        if accent { pal.accent } else { pal.text },
        Align::Center,
        Weight::Semibold,
    );
}

fn draw_subtle_checker(canvas: &Canvas, r: Rect, pal: &ResolvedShellPalette) {
    let tile = 10.0f32;
    let c1 = pal.card.alpha(0.65);
    let c2 = pal.surface.alpha(0.95);
    canvas.fill(r, c2);
    let cols = (r.w / tile).ceil() as usize;
    let rows = (r.h / tile).ceil() as usize;
    // Cap draw count for very large 1:1 zoomed images so frame time stays < 1 ms.
    let step = if cols * rows > 1800 { 2 } else { 1 };
    let t = tile * step as f32;
    let mut y = r.y;
    let mut ri = 0usize;
    while y < r.bottom() {
        let mut x = r.x;
        let mut ci = 0usize;
        while x < r.right() {
            if (ri + ci) % 2 == 0 {
                let cw = t.min(r.right() - x);
                let ch = t.min(r.bottom() - y);
                canvas.fill(rect(x, y, cw, ch), c1);
            }
            x += t;
            ci += 1;
        }
        y += t;
        ri += 1;
    }
}

/// Renders the audio/video waveform as **smooth rounded harmonic micro-pills** (mirrored symmetric
/// vertical capsules with subtle accent gradient and inner RMS core, zero jagged polyline segments).
fn draw_harmonic_waveform(
    canvas: &Canvas,
    r: Rect,
    buckets: &[WaveformBucket],
    pal: &ResolvedShellPalette,
) {
    canvas.round(r, 10.0, pal.card.alpha(0.72));
    canvas.round_line(r, 10.0, pal.border.alpha(0.65), 1.0);

    let mid_y = r.y + r.h * 0.5;
    canvas.line(
        r.x + 12.0,
        mid_y,
        r.right() - 12.0,
        mid_y,
        pal.border.alpha(0.45),
        1.0,
    );

    if buckets.is_empty() {
        return;
    }
    let inner_x = r.x + 14.0;
    let inner_w = (r.w - 28.0).max(20.0);
    let max_half_h = (r.h * 0.42).max(8.0);
    let n = buckets.len();
    let slot_w = inner_w / (n as f32);
    let pill_w = (slot_w * 0.62).clamp(2.2, 7.5);
    let radius = pill_w * 0.5;

    for (i, b) in buckets.iter().enumerate() {
        let cx = inner_x + (i as f32 + 0.5) * slot_w;
        // Soft 3-tap harmonic smoothing with neighbor buckets for organic silhouette.
        let prev_p = if i > 0 { buckets[i - 1].peak } else { b.peak };
        let next_p = if i + 1 < n { buckets[i + 1].peak } else { b.peak };
        let smooth_peak = (prev_p * 0.18 + b.peak * 0.64 + next_p * 0.18).clamp(0.0, 1.0);
        let half_peak = (smooth_peak.powf(0.85) * max_half_h).max(2.5);
        let peak_rect = rect(cx - pill_w * 0.5, mid_y - half_peak, pill_w, half_peak * 2.0);
        // Outer peak capsule (translucent accent).
        canvas.round(peak_rect, radius, pal.accent.alpha(0.34));

        // Inner RMS energy capsule (bright focused accent core).
        let half_rms = (b.rms.powf(0.85) * max_half_h).clamp(1.8, half_peak);
        let rms_w = (pill_w * 0.66).max(1.6);
        let rms_rect = rect(cx - rms_w * 0.5, mid_y - half_rms, rms_w, half_rms * 2.0);
        canvas.round(rms_rect, rms_w * 0.5, pal.accent.alpha(0.88));
    }
}

// ---------- DirectWrite Monospace & Custom Font Thread-Local Cache ----------

thread_local! {
    static QV_DWRITE: RefCell<Option<IDWriteFactory>> = const { RefCell::new(None) };
}

fn with_dwrite<R>(f: impl FnOnce(&IDWriteFactory) -> R) -> Option<R> {
    QV_DWRITE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok() };
        }
        slot.as_ref().map(f)
    })
}

fn create_mono_format(
    dw: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    right_align: bool,
) -> Option<IDWriteTextFormat> {
    unsafe {
        let fmt = dw
            .CreateTextFormat(
                w!("Consolas"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )
            .ok()?;
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = fmt.SetTextAlignment(if right_align {
            DWRITE_TEXT_ALIGNMENT_TRAILING
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        });
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        Some(fmt)
    }
}

#[derive(Default)]
struct QvMonoRenderCache {
    formats: std::collections::HashMap<(u32, u32, bool), (IDWriteTextFormat, f32)>,
    wide_buf: Vec<u16>,
}

thread_local! {
    static QV_MONO_CACHE: std::cell::RefCell<QvMonoRenderCache> = std::cell::RefCell::new(QvMonoRenderCache::default());
}

fn clear_qv_dwrite_caches() {
    QV_MONO_CACHE.with(|cell| {
        if let Ok(mut c) = cell.try_borrow_mut() {
            c.formats.clear();
        }
    });
    QV_DWRITE.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = None;
        }
    });
}

fn cached_mono_format_and_advance(
    dw: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align_right: bool,
) -> Option<(IDWriteTextFormat, f32)> {
    let key = ((size * 10.0).round() as u32, weight.0 as u32, align_right);
    QV_MONO_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((fmt, adv)) = cache.formats.get(&key) {
            return Some((fmt.clone(), *adv));
        }
        let fmt = create_mono_format(dw, size, weight, align_right)?;
        let sample_m = [b'M' as u16; 16];
        let adv = unsafe {
            dw.CreateTextLayout(&sample_m, &fmt, 400.0, size * 2.0)
                .ok()
                .and_then(|layout| {
                    let mut m = std::mem::zeroed();
                    layout
                        .GetMetrics(&mut m)
                        .ok()
                        .map(|_| m.widthIncludingTrailingWhitespace / 16.0)
                })
                .filter(|&a| a.is_finite() && a > 2.0)
                .unwrap_or(size * 0.60)
        };
        if cache.formats.len() >= 32 {
            cache.formats.clear();
        }
        cache.formats.insert(key, (fmt.clone(), adv));
        Some((fmt, adv))
    })
}

#[inline]
fn color_cache_key(color: Color) -> (u8, u8, u8, u8) {
    (
        (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn draw_dwrite_run_with_brush(
    canvas: &Canvas,
    fmt: &IDWriteTextFormat,
    r: Rect,
    text: &str,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
) {
    if text.is_empty() || r.w <= 0.5 || r.h <= 0.5 {
        return;
    }
    QV_MONO_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.wide_buf.clear();
        cache.wide_buf.extend(text.encode_utf16());
        let d2d_r = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: r.x,
            top: r.y,
            right: r.right(),
            bottom: r.bottom(),
        };
        unsafe {
            canvas.rt.DrawText(
                &cache.wide_buf,
                fmt,
                &d2d_r,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    });
}

fn draw_dwrite_run(
    canvas: &Canvas,
    fmt: &IDWriteTextFormat,
    r: Rect,
    text: &str,
    color: Color,
) {
    if text.is_empty() || r.w <= 0.5 || r.h <= 0.5 {
        return;
    }
    let brush_color = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    };
    if let Ok(brush) = unsafe { canvas.rt.CreateSolidColorBrush(&brush_color, None) } {
        draw_dwrite_run_with_brush(canvas, fmt, r, text, &brush);
    }
}

/// OKLCH-harmonized syntax colors adapted for light vs dark shell palettes.
fn syntax_color(kind: TokenKind, pal: &ResolvedShellPalette) -> Color {
    let dark = pal.surface.r * 0.299 + pal.surface.g * 0.587 + pal.surface.b * 0.114 < 0.5;
    if dark {
        match kind {
            TokenKind::Plain => pal.text,
            TokenKind::Keyword => Color { r: 0.77, g: 0.58, b: 0.98, a: 1.0 },      // Soft lavender-violet
            TokenKind::TypeOrMacro => Color { r: 0.49, g: 0.84, b: 0.96, a: 1.0 },  // Luminous cyan
            TokenKind::StringLit => Color { r: 0.62, g: 0.87, b: 0.58, a: 1.0 },    // Sage green
            TokenKind::Comment => pal.muted.alpha(0.90),
            TokenKind::Number => Color { r: 0.96, g: 0.74, b: 0.45, a: 1.0 },       // Warm amber
            TokenKind::Punct => pal.text2,
        }
    } else {
        match kind {
            TokenKind::Plain => pal.text,
            TokenKind::Keyword => Color { r: 0.48, g: 0.18, b: 0.74, a: 1.0 },      // Deep plum
            TokenKind::TypeOrMacro => Color { r: 0.05, g: 0.44, b: 0.62, a: 1.0 },  // Deep teal
            TokenKind::StringLit => Color { r: 0.14, g: 0.49, b: 0.22, a: 1.0 },    // Forest green
            TokenKind::Comment => pal.muted,
            TokenKind::Number => Color { r: 0.74, g: 0.36, b: 0.06, a: 1.0 },       // Burnt sienna
            TokenKind::Punct => pal.text2,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_code_lines_d2d(
    canvas: &Canvas,
    body: Rect,
    lines: &[CodeLine],
    scroll_y: f32,
    line_h: f32,
    font_sz: f32,
    gutter_w: f32,
    pal: &ResolvedShellPalette,
) {
    canvas.round(body, 8.0, pal.card.alpha(0.78));
    canvas.round_line(body, 8.0, pal.border.alpha(0.55), 1.0);
    // Gutter divider.
    canvas.line(
        body.x + gutter_w,
        body.y + 4.0,
        body.x + gutter_w,
        body.bottom() - 4.0,
        pal.border.alpha(0.45),
        1.0,
    );

    let first = ((scroll_y / line_h).floor() as isize).max(0) as usize;
    let vis_count = ((body.h / line_h).ceil() as usize) + 2;
    let last = (first + vis_count).min(lines.len());

    let _ = with_dwrite(|dw| {
        let Some((fmt_code, char_adv)) =
            cached_mono_format_and_advance(dw, font_sz, DWRITE_FONT_WEIGHT_REGULAR, false)
        else {
            return;
        };
        let Some((fmt_num, _)) =
            cached_mono_format_and_advance(dw, font_sz * 0.92, DWRITE_FONT_WEIGHT_REGULAR, true)
        else {
            return;
        };
        // Per-frame local brush pool (at most ~8 syntax colors, released immediately before EndDraw!).
        let mut frame_brushes: std::collections::HashMap<
            (u8, u8, u8, u8),
            windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        > = std::collections::HashMap::with_capacity(10);
        let mut get_brush = |col: Color| -> Option<windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush> {
            let k = color_cache_key(col);
            if let Some(b) = frame_brushes.get(&k) {
                return Some(b.clone());
            }
            let c = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                r: col.r,
                g: col.g,
                b: col.b,
                a: col.a,
            };
            let b = unsafe { canvas.rt.CreateSolidColorBrush(&c, None).ok()? };
            frame_brushes.insert(k, b.clone());
            Some(b)
        };
        let num_brush = get_brush(pal.muted.alpha(0.75));
        for line in &lines[first..last] {
            let y = body.y + 6.0 + (line.line_no - 1) as f32 * line_h - scroll_y;
            if y + line_h < body.y || y > body.bottom() {
                continue;
            }
            if let Some(ref nb) = num_brush {
                let num_s = line.line_no.to_string();
                draw_dwrite_run_with_brush(
                    canvas,
                    &fmt_num,
                    rect(body.x + 2.0, y, gutter_w - 10.0, line_h),
                    &num_s,
                    nb,
                );
            }
            let mut x = body.x + gutter_w + 10.0;
            for span in &line.spans {
                if x >= body.right() - 6.0 {
                    break;
                }
                let span_w = (span.text.chars().count() as f32) * char_adv;
                let avail_w = (body.right() - 6.0 - x).max(0.0);
                if let Some(b) = get_brush(syntax_color(span.kind, pal)) {
                    draw_dwrite_run_with_brush(
                        canvas,
                        &fmt_code,
                        rect(x, y, avail_w, line_h),
                        &span.text,
                        &b,
                    );
                }
                x += span_w;
            }
        }
    });
}

fn draw_mono_plain_lines_d2d(
    canvas: &Canvas,
    body: Rect,
    lines: &[String],
    scroll_y: f32,
    line_h: f32,
    font_sz: f32,
    pal: &ResolvedShellPalette,
) {
    canvas.round(body, 8.0, pal.card.alpha(0.78));
    canvas.round_line(body, 8.0, pal.border.alpha(0.55), 1.0);
    let first = ((scroll_y / line_h).floor() as isize).max(0) as usize;
    let vis_count = ((body.h / line_h).ceil() as usize) + 2;
    let last = (first + vis_count).min(lines.len());
    let _ = with_dwrite(|dw| {
        let Some((fmt, _)) =
            cached_mono_format_and_advance(dw, font_sz, DWRITE_FONT_WEIGHT_REGULAR, false)
        else {
            return;
        };
        let c = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: pal.text.r,
            g: pal.text.g,
            b: pal.text.b,
            a: pal.text.a,
        };
        let Ok(brush) = (unsafe { canvas.rt.CreateSolidColorBrush(&c, None) }) else {
            return;
        };
        for (idx, text) in lines.iter().enumerate().take(last).skip(first) {
            let y = body.y + 6.0 + idx as f32 * line_h - scroll_y;
            if y + line_h < body.y || y > body.bottom() {
                continue;
            }
            draw_dwrite_run_with_brush(
                canvas,
                &fmt,
                rect(body.x + 10.0, y, (body.w - 20.0).max(40.0), line_h),
                text,
                &brush,
            );
        }
    });
}

fn flatten_md_spans(spans: &[MdSpan]) -> String {
    let mut s = String::new();
    for sp in spans {
        s.push_str(&sp.text);
    }
    s
}

fn draw_md_inline_row(
    canvas: &Canvas,
    r: Rect,
    spans: &[MdSpan],
    size: f32,
    base_weight: Weight,
    pal: &ResolvedShellPalette,
) {
    // Fast path for single-style lines or multi-span horizontal flow.
    if spans.len() <= 1 {
        let text = spans.first().map_or("", |s| s.text.as_str());
        let wt = spans
            .first()
            .map_or(base_weight, |s| match s.style {
                MdSpanStyle::Bold => Weight::Semibold,
                _ => base_weight,
            });
        canvas.text_wrap_raw(r, text, size, pal.text, wt);
        return;
    }
    let mut x = r.x;
    for sp in spans {
        if x >= r.right() {
            break;
        }
        let wt = match sp.style {
            MdSpanStyle::Bold => Weight::Semibold,
            _ => base_weight,
        };
        let w = crate::ui::gfx::measure_raw(&sp.text, size, wt).min(r.right() - x);
        match sp.style {
            MdSpanStyle::Code => {
                let pill = rect(x, r.y + 1.0, (w + 8.0).min(r.right() - x), r.h - 2.0);
                canvas.round(pill, 4.0, pal.card);
                canvas.round_line(pill, 4.0, pal.border.alpha(0.55), 1.0);
                canvas.text_raw(
                    rect(pill.x + 4.0, r.y, (pill.w - 8.0).max(4.0), r.h),
                    &sp.text,
                    size * 0.92,
                    pal.accent,
                    Align::Left,
                    Weight::Semibold,
                );
                x += pill.w + 3.0;
            }
            MdSpanStyle::Italic => {
                canvas.text_raw(rect(x, r.y, w + 2.0, r.h), &sp.text, size, pal.text2, Align::Left, wt);
                x += w + 1.0;
            }
            _ => {
                canvas.text_raw(rect(x, r.y, w + 2.0, r.h), &sp.text, size, pal.text, Align::Left, wt);
                x += w + 1.0;
            }
        }
    }
}

fn draw_markdown_d2d(
    canvas: &Canvas,
    body: Rect,
    blocks: &[MdBlock],
    scroll_y: f32,
    compact: bool,
    pal: &ResolvedShellPalette,
) -> f32 {
    let mut y = body.y + 4.0 - scroll_y;
    let pad_x = if compact { 4.0 } else { 14.0 };
    let content_w = (body.w - pad_x * 2.0).max(80.0);

    for b in blocks {
        match b {
            MdBlock::Heading { level, spans } => {
                let (sz, lh) = match level {
                    1 => (if compact { 15.5 } else { 20.0 }, if compact { 24.0 } else { 30.0 }),
                    2 => (if compact { 14.0 } else { 16.5 }, if compact { 21.0 } else { 25.0 }),
                    _ => (if compact { 12.5 } else { 14.0 }, if compact { 19.0 } else { 22.0 }),
                };
                let r = rect(body.x + pad_x, y, content_w, lh);
                if r.bottom() >= body.y && r.y <= body.bottom() {
                    let txt = flatten_md_spans(spans);
                    canvas.text_raw(r, &txt, sz, pal.text, Align::Left, Weight::Semibold);
                    if *level == 1 {
                        canvas.line(r.x, r.bottom() - 1.0, r.right(), r.bottom() - 1.0, pal.border.alpha(0.55), 1.0);
                    }
                }
                y += lh + 6.0;
            }
            MdBlock::Paragraph { spans } => {
                let sz = if compact { 11.5 } else { 13.0 };
                let flat = flatten_md_spans(spans);
                let (_, mh) = crate::ui::gfx::measure_raw_box(&flat, sz, Weight::Regular, Some(content_w));
                let h = mh.max(20.0) + 4.0;
                let r = rect(body.x + pad_x, y, content_w, h);
                if r.bottom() >= body.y && r.y <= body.bottom() {
                    if h <= 26.0 && spans.len() > 1 {
                        draw_md_inline_row(canvas, r, spans, sz, Weight::Regular, pal);
                    } else {
                        canvas.text_wrap_raw(r, &flat, sz, pal.text, Weight::Regular);
                    }
                }
                y += h + 8.0;
            }
            MdBlock::Bullet { prefix, indent, spans } => {
                let sz = if compact { 11.5 } else { 12.5 };
                let ind = (*indent as f32) * 14.0;
                let flat = flatten_md_spans(spans);
                let text_w = (content_w - ind - 22.0).max(40.0);
                let (_, mh) = crate::ui::gfx::measure_raw_box(&flat, sz, Weight::Regular, Some(text_w));
                let h = mh.max(19.0) + 2.0;
                let r = rect(body.x + pad_x + ind, y, content_w - ind, h);
                if r.bottom() >= body.y && r.y <= body.bottom() {
                    canvas.text_raw(rect(r.x, r.y, 18.0, 20.0), prefix, sz, pal.accent, Align::Left, Weight::Semibold);
                    let tr = rect(r.x + 20.0, r.y, text_w, h);
                    if h <= 24.0 && spans.len() > 1 {
                        draw_md_inline_row(canvas, tr, spans, sz, Weight::Regular, pal);
                    } else {
                        canvas.text_wrap_raw(tr, &flat, sz, pal.text, Weight::Regular);
                    }
                }
                y += h + 4.0;
            }
            MdBlock::Blockquote { spans } => {
                let sz = if compact { 11.5 } else { 12.5 };
                let flat = flatten_md_spans(spans);
                let inner_w = (content_w - 22.0).max(40.0);
                let (_, mh) = crate::ui::gfx::measure_raw_box(&flat, sz, Weight::Regular, Some(inner_w));
                let h = mh.max(20.0) + 12.0;
                let box_r = rect(body.x + pad_x, y, content_w, h);
                if box_r.bottom() >= body.y && box_r.y <= body.bottom() {
                    canvas.round(box_r, 6.0, pal.card.alpha(0.65));
                    canvas.round(rect(box_r.x, box_r.y, 3.5, box_r.h), 2.0, pal.accent);
                    canvas.text_wrap_raw(
                        rect(box_r.x + 14.0, box_r.y + 6.0, inner_w, h - 10.0),
                        &flat,
                        sz,
                        pal.text2,
                        Weight::Regular,
                    );
                }
                y += h + 8.0;
            }
            MdBlock::CodeBlock { lang, lines } => {
                let lh = if compact { 14.5 } else { 17.0 };
                let header_h = if lang.is_empty() { 0.0 } else { 18.0 };
                let h = header_h + (lines.len().max(1) as f32) * lh + 12.0;
                let box_r = rect(body.x + pad_x, y, content_w, h);
                if box_r.bottom() >= body.y && box_r.y <= body.bottom() {
                    canvas.round(box_r, 7.0, pal.card.alpha(0.85));
                    canvas.round_line(box_r, 7.0, pal.border.alpha(0.55), 1.0);
                    if !lang.is_empty() {
                        canvas.text_raw(
                            rect(box_r.x + 10.0, box_r.y + 2.0, box_r.w - 20.0, 16.0),
                            lang,
                            10.0,
                            pal.muted,
                            Align::Left,
                            Weight::Semibold,
                        );
                    }
                    let _ = with_dwrite(|dw| {
                        let Some(fmt) = create_mono_format(
                            dw,
                            if compact { 10.0 } else { 11.5 },
                            DWRITE_FONT_WEIGHT_REGULAR,
                            false,
                        ) else {
                            return;
                        };
                        for (i, ln) in lines.iter().enumerate() {
                            let ly = box_r.y + 6.0 + header_h + i as f32 * lh;
                            if ly + lh < body.y || ly > body.bottom() {
                                continue;
                            }
                            draw_dwrite_run(
                                canvas,
                                &fmt,
                                rect(box_r.x + 10.0, ly, (box_r.w - 20.0).max(20.0), lh),
                                ln,
                                pal.text,
                            );
                        }
                    });
                }
                y += h + 8.0;
            }
            MdBlock::Rule => {
                if y >= body.y && y <= body.bottom() {
                    canvas.line(
                        body.x + pad_x,
                        y + 5.0,
                        body.x + pad_x + content_w,
                        y + 5.0,
                        pal.border.alpha(0.75),
                        1.0,
                    );
                }
                y += 12.0;
            }
        }
    }
    (y + scroll_y) - body.y + 10.0
}

fn draw_font_waterfall_d2d(
    canvas: &Canvas,
    body: Rect,
    meta: &FontMetadata,
    custom_coll: Option<&IDWriteFontCollection1>,
    scroll_y: f32,
    compact: bool,
    pal: &ResolvedShellPalette,
) -> f32 {
    let mut y = body.y + 6.0 - scroll_y;
    let pad_x = if compact { 6.0 } else { 14.0 };
    let w = (body.w - pad_x * 2.0).max(80.0);

    // Header specimen metadata card.
    let info_r = rect(body.x + pad_x, y, w, 46.0);
    if info_r.bottom() >= body.y && info_r.y <= body.bottom() {
        canvas.round(info_r, 8.0, pal.card.alpha(0.78));
        canvas.round_line(info_r, 8.0, pal.border.alpha(0.55), 1.0);
        canvas.text_raw(
            rect(info_r.x + 12.0, info_r.y + 4.0, (info_r.w - 24.0).max(40.0), 20.0),
            &format!("{}  —  {}", meta.family, meta.subfamily),
            13.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        let sub = format!(
            "{}  ·  {} glyphs{}",
            meta.format_label,
            meta.num_glyphs,
            if meta.version.is_empty() {
                String::new()
            } else {
                format!("  ·  {}", meta.version)
            }
        );
        canvas.text_raw(
            rect(info_r.x + 12.0, info_r.y + 24.0, (info_r.w - 24.0).max(40.0), 18.0),
            &sub,
            11.0,
            pal.muted,
            Align::Left,
            Weight::Regular,
        );
    }
    y += 58.0;

    let sizes: &[f32] = if compact {
        &[14.0, 22.0, 32.0]
    } else {
        &[14.0, 22.0, 34.0, 48.0]
    };
    let pangram = "The quick brown fox jumps over the lazy dog 0123456789";
    let family_h = HSTRING::from(meta.family.as_str());
    let base_coll: Option<IDWriteFontCollection> =
        custom_coll.and_then(|c| c.cast::<IDWriteFontCollection>().ok());
    let weight = if meta.subfamily.to_ascii_lowercase().contains("bold") {
        DWRITE_FONT_WEIGHT_BOLD
    } else if meta.subfamily.to_ascii_lowercase().contains("semi") {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_REGULAR
    };
    let style = if meta.subfamily.to_ascii_lowercase().contains("italic")
        || meta.subfamily.to_ascii_lowercase().contains("oblique")
    {
        DWRITE_FONT_STYLE_ITALIC
    } else {
        DWRITE_FONT_STYLE_NORMAL
    };

    let _ = with_dwrite(|dw| {
        for &pt in sizes {
            // Convert typographic points to DIPs (`pt * 96 / 72`).
            let dip = pt * (96.0 / 72.0);
            let row_h = (dip * 1.38).max(26.0);
            let lbl_r = rect(body.x + pad_x, y, 44.0, row_h);
            let txt_r = rect(body.x + pad_x + 48.0, y, (w - 48.0).max(40.0), row_h);
            if txt_r.bottom() >= body.y && txt_r.y <= body.bottom() {
                canvas.text_raw(
                    lbl_r,
                    &format!("{} pt", pt as u32),
                    10.5,
                    pal.muted,
                    Align::Left,
                    Weight::Semibold,
                );
                unsafe {
                    if let Ok(fmt) = dw.CreateTextFormat(
                        PCWSTR(family_h.as_ptr()),
                        base_coll.as_ref(),
                        weight,
                        style,
                        DWRITE_FONT_STRETCH_NORMAL,
                        dip,
                        w!("en-US"),
                    ) {
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                        draw_dwrite_run(canvas, &fmt, txt_r, pangram, pal.text);
                    }
                }
                canvas.line(
                    body.x + pad_x,
                    y + row_h + 2.0,
                    body.x + pad_x + w,
                    y + row_h + 2.0,
                    pal.border.alpha(0.32),
                    1.0,
                );
            }
            y += row_h + 10.0;
        }

        // Character set specimen row.
        if !compact {
            let specimen = "ABCDEFGHIJKLMNOPQRSTUVWXYZ  abcdefghijklmnopqrstuvwxyz\n0123456789  !@#$%^&*()_+-=[]{}|;:',.<>?/  ÁÉÍÓÚ ÃÕ Ç Ñ";
            let spec_r = rect(body.x + pad_x, y + 6.0, w, 64.0);
            if spec_r.bottom() >= body.y && spec_r.y <= body.bottom() {
                unsafe {
                    if let Ok(fmt) = dw.CreateTextFormat(
                        PCWSTR(family_h.as_ptr()),
                        base_coll.as_ref(),
                        weight,
                        style,
                        DWRITE_FONT_STRETCH_NORMAL,
                        18.0,
                        w!("en-US"),
                    ) {
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                        draw_dwrite_run(canvas, &fmt, spec_r, specimen, pal.text2);
                    }
                }
            }
            y += 76.0;
        }
    });

    (y + scroll_y) - body.y + 8.0
}

// ---------- Unit Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quickview_format_classification_and_cloud_guard() {
        // Cloud-only ALWAYS wins over every format (Zero-Hydration Cloud Guard).
        assert_eq!(
            classify_quickview_format("png", false, true),
            QuickViewFormat::CloudPlaceholder
        );
        assert_eq!(
            classify_quickview_format("mp4", false, true),
            QuickViewFormat::CloudPlaceholder
        );
        assert_eq!(
            classify_quickview_format("pdf", false, true),
            QuickViewFormat::CloudPlaceholder
        );
        assert_eq!(
            classify_quickview_format("zip", false, true),
            QuickViewFormat::CloudPlaceholder
        );

        // Local 7 formats map cleanly.
        assert_eq!(classify_quickview_format("jxr", false, false), QuickViewFormat::Image);
        assert_eq!(classify_quickview_format("hdr", false, false), QuickViewFormat::Image);
        assert_eq!(classify_quickview_format("svg", false, false), QuickViewFormat::Image);
        assert_eq!(classify_quickview_format("flac", false, false), QuickViewFormat::Audio);
        assert_eq!(classify_quickview_format("mkv", false, false), QuickViewFormat::Video);
        assert_eq!(classify_quickview_format("rs", false, false), QuickViewFormat::Code);
        assert_eq!(classify_quickview_format("wgsl", false, false), QuickViewFormat::Code);
        assert_eq!(classify_quickview_format("md", false, false), QuickViewFormat::Markdown);
        assert_eq!(classify_quickview_format("pdf", false, false), QuickViewFormat::Pdf);
        assert_eq!(classify_quickview_format("ttf", false, false), QuickViewFormat::Font);
        assert_eq!(classify_quickview_format("otf", false, false), QuickViewFormat::Font);
        assert_eq!(classify_quickview_format("ttc", false, false), QuickViewFormat::Font);
        assert_eq!(classify_quickview_format("7z", false, false), QuickViewFormat::Archive);
        assert_eq!(classify_quickview_format("bin", false, false), QuickViewFormat::BinaryHex);
    }

    #[test]
    fn code_lexer_handles_rust_multiline_comments_strings_macros_and_utf8() {
        let src = "/* block\nstill comment */\npub fn main() {\n    let s = \"olá \\\"mundo\\\"\"; // trailing\n    println!(\"{}\", 42_u32);\n}\n";
        let lines = tokenize_code_lines(src, "rs", 100);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0].spans[0].kind, TokenKind::Comment);
        assert_eq!(lines[1].spans[0].kind, TokenKind::Comment);
        assert!(lines[2]
            .spans
            .iter()
            .any(|s| s.kind == TokenKind::Keyword && s.text == "pub"));
        assert!(lines[3]
            .spans
            .iter()
            .any(|s| s.kind == TokenKind::StringLit && s.text.contains("olá")));
        assert!(lines[3]
            .spans
            .iter()
            .any(|s| s.kind == TokenKind::Comment && s.text.contains("trailing")));
        assert!(lines[4]
            .spans
            .iter()
            .any(|s| s.kind == TokenKind::TypeOrMacro && s.text == "println!"));
        assert!(lines[4]
            .spans
            .iter()
            .any(|s| s.kind == TokenKind::Number && s.text == "42_u32"));
    }

    #[test]
    fn bounded_text_decoder_handles_boms_and_binary_nuls() {
        assert_eq!(decode_bounded_text(b"\xEF\xBB\xBFhello").as_deref(), Some("hello"));
        let utf16le = [0xFF, 0xFE, b'H', 0, b'i', 0];
        assert_eq!(decode_bounded_text(&utf16le).as_deref(), Some("Hi"));
        assert_eq!(decode_bounded_text(&[0x4D, 0x5A, 0x90, 0x00, 0x03]), None);

        let hex = format_hex_dump_lines(&[0x4D, 0x5A, 0x90, 0x00]);
        assert_eq!(hex.len(), 1);
        assert!(hex[0].contains("4D 5A 90 00"));
        assert!(hex[0].contains("|MZ..|"));
    }

    #[test]
    fn markdown_parser_extracts_headings_quotes_lists_code_and_inline() {
        let md = "# Title\n\n> Callout **bold** `code`\n\n- Bullet one\n1. Ordered\n\n```rs\nlet x = 1;\n```\n---\n";
        let blocks = parse_markdown_blocks(md, 64);
        assert!(matches!(blocks[0], MdBlock::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], MdBlock::Blockquote { .. }));
        if let MdBlock::Blockquote { ref spans } = blocks[1] {
            assert!(spans.iter().any(|s| s.style == MdSpanStyle::Bold && s.text == "bold"));
            assert!(spans.iter().any(|s| s.style == MdSpanStyle::Code && s.text == "code"));
        }
        assert!(matches!(blocks[2], MdBlock::Bullet { .. }));
        assert!(matches!(blocks[3], MdBlock::Bullet { .. }));
        assert!(matches!(blocks[4], MdBlock::CodeBlock { .. }));
        assert!(matches!(blocks[5], MdBlock::Rule));
    }

    #[test]
    fn wav_parser_and_waveform_downsampling_compute_valid_peaks_and_rms() {
        // Synthesize a valid 16-bit mono 44.1 kHz WAV (0.1 s = 4410 samples) with a half-scale sine.
        let sr = 44_100u32;
        let samples = 4410usize;
        let data_bytes = (samples * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            let v = ((i as f32 * 0.12).sin() * 16_384.0) as i16;
            wav.extend_from_slice(&v.to_le_bytes());
        }

        let parsed = parse_wav_waveform_bytes(&wav, WAVEFORM_BUCKETS).expect("valid wav");
        assert_eq!(parsed.sample_rate, 44_100);
        assert_eq!(parsed.channels, 1);
        assert_eq!(parsed.duration_ms, 100);
        assert_eq!(parsed.buckets.len(), WAVEFORM_BUCKETS);
        assert!(parsed.buckets.iter().all(|b| b.peak >= b.rms && b.peak <= 1.0));
        assert!(parsed.buckets.iter().any(|b| b.peak > 0.5));
    }

    #[test]
    fn pdf_page_count_and_font_metadata_parsers_handle_synthetic_buffers() {
        let pdf = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 17 /Kids [] >> endobj\n";
        assert_eq!(parse_pdf_page_count(pdf), Some(17));

        // Build minimal TrueType header with `maxp` (42 glyphs) and `name` ("Prisma Sans").
        let mut ttf = vec![0u8; 256];
        ttf[0..4].copy_from_slice(&[0x00, 0x01, 0x00, 0x00]); // TrueType
        ttf[4..6].copy_from_slice(&2u16.to_be_bytes()); // 2 tables
        // Table 0: maxp at offset 64, len 6
        ttf[12..16].copy_from_slice(b"maxp");
        ttf[20..24].copy_from_slice(&64u32.to_be_bytes());
        ttf[24..28].copy_from_slice(&6u32.to_be_bytes());
        ttf[68..70].copy_from_slice(&42u16.to_be_bytes());
        // Table 1: name at offset 80, len 64
        ttf[28..32].copy_from_slice(b"name");
        ttf[36..40].copy_from_slice(&80u32.to_be_bytes());
        ttf[40..44].copy_from_slice(&64u32.to_be_bytes());
        // name header: format=0, count=1, stringOffset=18
        ttf[82..84].copy_from_slice(&1u16.to_be_bytes());
        ttf[84..86].copy_from_slice(&18u16.to_be_bytes());
        // record 0: platform=3, enc=1, lang=0x0409, nameId=1, len=22, offset=0
        ttf[86..88].copy_from_slice(&3u16.to_be_bytes());
        ttf[88..90].copy_from_slice(&1u16.to_be_bytes());
        ttf[90..92].copy_from_slice(&0x0409u16.to_be_bytes());
        ttf[92..94].copy_from_slice(&1u16.to_be_bytes());
        let fam_u16: Vec<u16> = "Prisma Sans".encode_utf16().collect();
        let fam_len = (fam_u16.len() * 2) as u16;
        ttf[94..96].copy_from_slice(&fam_len.to_be_bytes());
        ttf[96..98].copy_from_slice(&0u16.to_be_bytes());
        for (idx, u) in fam_u16.iter().enumerate() {
            let off = 80 + 18 + idx * 2;
            ttf[off..off + 2].copy_from_slice(&u.to_be_bytes());
        }

        let meta = parse_font_metadata(&ttf, "Fallback");
        assert_eq!(meta.format_label, "TrueType");
        assert_eq!(meta.num_glyphs, 42);
        assert_eq!(meta.family, "Prisma Sans");
    }

    #[test]
    fn tokenize_code_lines_handles_escaped_multibyte_utf8_without_panic() {
        let src = "let p = r\"C:\\Usuários\\ação\";\nlet q = \"\\é\\ç\\ã\";\n";
        let lines = tokenize_code_lines(src, "rs", 100);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].spans.iter().any(|s| s.kind == TokenKind::StringLit));
        assert!(lines[1].spans.iter().any(|s| s.kind == TokenKind::StringLit));
    }

    #[test]
    fn archive_preview_on_worker_lists_real_zip_and_respects_cloud_guard() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_qv_arc_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let sample = dir.join("hello.txt");
        let _ = std::fs::write(&sample, "hello quickview world!".repeat(50));
        let zip_path = dir.join("sample.zip");
        let _ = archive::create_zip_multicore(&[sample.clone()], &zip_path);

        let latest = AtomicU64::new(1);
        // 1. Cloud guard blocks archive read completely.
        let cloud_req = QvWorkerRequest {
            gen: 1,
            path: zip_path.clone(),
            name: "sample.zip".into(),
            ext_lower: "zip".into(),
            size: 100,
            is_dir: false,
            is_cloud_only: true,
            cloud_provider: "OneDrive".into(),
            max_img_px: 1600,
        };
        assert!(matches!(
            decode_quickview_on_worker(&cloud_req, &latest),
            QuickViewContent::CloudPlaceholder { .. }
        ));

        // 2. Local zip lists entries + compression ratio.
        let local_req = QvWorkerRequest {
            is_cloud_only: false,
            ..cloud_req
        };
        match decode_quickview_on_worker(&local_req, &latest) {
            QuickViewContent::Archive(arc) => {
                assert_eq!(arc.total_files, 1);
                assert!(arc.uncompressed_bytes > 500);
                assert!(arc.ratio_pct > 50.0);
            }
            _ => panic!("expected archive preview content"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
