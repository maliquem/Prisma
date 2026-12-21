//! Leitura direta de SMBIOS via `GetSystemFirmwareTable('RSMB', 0)` (< 1 ms, sem WMI, sem Admin).
//! Extrai Type 0 (BIOS), Type 2 (Placa-mãe) e Type 17 (Pentes de RAM / XMP / canais).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RamModule {
    pub size_mb: u32,
    pub rated_speed_mhz: u32,
    pub configured_speed_mhz: u32,
    pub device_locator: String,
    pub bank_locator: String,
    pub memory_type: String,
    pub manufacturer: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SmbiosInfo {
    pub bios_vendor: String,
    pub bios_version: String,
    /// Data como gravada na SMBIOS (geralmente `MM/DD/YYYY`).
    pub bios_date: String,
    pub bios_year: Option<u32>,
    pub bios_month: Option<u32>,
    pub bios_age_months: Option<u32>,
    pub board_manufacturer: String,
    pub board_product: String,
    pub board_version: String,
    pub total_slots: u32,
    pub modules: Vec<RamModule>,
    /// SMBIOS Type 3 Chassis Type (bits 0..6): 8/9/10/11/14/30/31/32 = notebook/portátil.
    #[serde(default)]
    pub chassis_type: u8,
}

impl SmbiosInfo {
    /// True quando o chassi SMBIOS Type 3 indica notebook, ultrabook ou tablet portátil.
    pub fn is_portable_chassis(&self) -> bool {
        matches!(self.chassis_type, 8 | 9 | 10 | 11 | 14 | 30 | 31 | 32)
    }
    /// True quando algum pente roda abaixo da velocidade nominal (XMP/DOCP desligado).
    pub fn xmp_disabled(&self) -> bool {
        self.modules.iter().any(|m| m.rated_speed_mhz >= 2666 && m.configured_speed_mhz > 0 && m.configured_speed_mhz + 100 < m.rated_speed_mhz)
    }

    /// True quando há 1 pente só ou 2 pentes instalados no mesmo canal (single-channel).
    pub fn is_single_channel(&self) -> bool {
        if self.modules.len() == 1 {
            return true;
        }
        if self.modules.len() == 2 {
            let ch0 = infer_channel(&self.modules[0].device_locator, &self.modules[0].bank_locator);
            let ch1 = infer_channel(&self.modules[1].device_locator, &self.modules[1].bank_locator);
            if let (Some(a), Some(b)) = (ch0, ch1) {
                return a == b;
            }
        }
        false
    }

    /// True quando há pentes com velocidades nominais diferentes.
    pub fn has_mixed_speeds(&self) -> bool {
        let mut speeds: Vec<u32> = self.modules.iter().map(|m| m.rated_speed_mhz).filter(|&s| s > 0).collect();
        speeds.sort_unstable();
        speeds.dedup();
        speeds.len() > 1
    }
}

fn infer_channel(dev: &str, bank: &str) -> Option<char> {
    let combined = format!("{} {}", dev.to_ascii_uppercase(), bank.to_ascii_uppercase());
    for token in combined.split(|c: char| !c.is_ascii_alphanumeric()) {
        if let Some(rest) = token.strip_prefix("DIMM") {
            let first = rest.chars().next();
            if matches!(first, Some('A' | 'B' | 'C' | 'D')) {
                return first;
            }
        }
        if let Some(rest) = token.strip_prefix("CHANNEL") {
            let first = rest.chars().next();
            if matches!(first, Some('A' | 'B' | 'C' | 'D')) {
                return first;
            }
        }
        if token.len() == 2 {
            let b = token.as_bytes();
            if matches!(b[0], b'A' | b'B' | b'C' | b'D') && b[1].is_ascii_digit() {
                return Some(b[0] as char);
            }
        }
    }
    None
}

fn smbios_string(strings: &[u8], index: u8) -> String {
    if index == 0 {
        return String::new();
    }
    let mut cur = 1u8;
    let mut start = 0usize;
    while start < strings.len() {
        let end = strings[start..].iter().position(|&b| b == 0).map_or(strings.len(), |e| start + e);
        if end == start {
            break;
        }
        if cur == index {
            return String::from_utf8_lossy(&strings[start..end]).trim().to_string();
        }
        cur = cur.saturating_add(1);
        start = end + 1;
    }
    String::new()
}

/// Extrai `(ano, mês)` de datas SMBIOS (`MM/DD/YYYY`, `MM/DD/YY` ou `YYYY-MM-DD`).
pub fn parse_bios_date(raw: &str) -> Option<(u32, u32)> {
    let s = raw.trim();
    if let Some((a, rest)) = s.split_once('/') {
        let (b, c) = rest.split_once('/')?;
        let month: u32 = a.trim().parse().ok()?;
        let _day: u32 = b.trim().parse().ok()?;
        let mut year: u32 = c.trim().parse().ok()?;
        if year < 100 {
            year += if year >= 80 { 1900 } else { 2000 };
        }
        if (1..=12).contains(&month) && (1990..=2100).contains(&year) {
            return Some((year, month));
        }
    }
    if let Some((y, rest)) = s.split_once('-') {
        let (m, _) = rest.split_once('-')?;
        let year: u32 = y.trim().parse().ok()?;
        let month: u32 = m.trim().parse().ok()?;
        if (1..=12).contains(&month) && (1990..=2100).contains(&year) {
            return Some((year, month));
        }
    }
    None
}

fn current_year_month() -> (u32, u32) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (st.wYear as u32, st.wMonth as u32)
}

pub fn parse_raw_smbios(t: &[u8], now_ym: (u32, u32)) -> SmbiosInfo {
    let mut info = SmbiosInfo::default();
    let mut off = 0usize;
    while off + 4 <= t.len() {
        let ty = t[off];
        let len = t[off + 1] as usize;
        if len < 4 || off + len > t.len() || ty == 127 {
            break;
        }
        let s = &t[off..off + len];
        // A seção de strings termina em dois zeros consecutivos.
        let str_start = off + len;
        let mut end = str_start;
        while end + 1 < t.len() && (t[end] != 0 || t[end + 1] != 0) {
            end += 1;
        }
        let strings = t.get(str_start..end).unwrap_or(&[]);
        let u16_at = |i: usize| s.get(i..i + 2).map_or(0u32, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
        let u32_at = |i: usize| s.get(i..i + 4).map_or(0u32, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));

        match ty {
            0 if len >= 0x09 => {
                info.bios_vendor = smbios_string(strings, s[0x04]);
                info.bios_version = smbios_string(strings, s[0x05]);
                info.bios_date = smbios_string(strings, s[0x08]);
                if let Some((y, m)) = parse_bios_date(&info.bios_date) {
                    info.bios_year = Some(y);
                    info.bios_month = Some(m);
                    let now_total = now_ym.0 as i32 * 12 + now_ym.1 as i32;
                    let bios_total = y as i32 * 12 + m as i32;
                    info.bios_age_months = Some((now_total - bios_total).max(0) as u32);
                }
            }
            2 if len >= 0x07 => {
                info.board_manufacturer = smbios_string(strings, s[0x04]);
                info.board_product = smbios_string(strings, s[0x05]);
                info.board_version = smbios_string(strings, s[0x06]);
            }
            3 if len >= 0x06 => {
                info.chassis_type = s[0x05] & 0x7F;
            }
            17 if len >= 0x17 => {
                info.total_slots += 1;
                let raw_size = u16_at(0x0C);
                if raw_size != 0 && raw_size != 0xFFFF {
                    let size_mb = if raw_size == 0x7FFF && len >= 0x20 {
                        u32_at(0x1C) & 0x7FFF_FFFF
                    } else if raw_size & 0x8000 != 0 {
                        (raw_size & 0x7FFF) / 1024
                    } else {
                        raw_size
                    };
                    if size_mb > 0 {
                        let mem_type = match s[0x12] {
                            0x18 => "DDR3",
                            0x1A => "DDR4",
                            0x1D => "LPDDR3",
                            0x1E => "LPDDR4",
                            0x22 => "DDR5",
                            0x23 => "LPDDR5",
                            _ => "RAM",
                        };
                        let rated = u16_at(0x15);
                        let configured = if len >= 0x22 && u16_at(0x20) != 0 {
                            u16_at(0x20)
                        } else {
                            rated
                        };
                        let device_locator = smbios_string(strings, s[0x10]);
                        let bank_locator = smbios_string(strings, s[0x11]);
                        let manufacturer = if len >= 0x18 { smbios_string(strings, s[0x17]) } else { String::new() };
                        info.modules.push(RamModule {
                            size_mb,
                            rated_speed_mhz: rated,
                            configured_speed_mhz: configured,
                            device_locator,
                            bank_locator,
                            memory_type: mem_type.to_string(),
                            manufacturer,
                        });
                    }
                }
            }
            _ => {}
        }
        off = end + 2;
    }
    info
}

pub fn collect() -> SmbiosInfo {
    use windows::Win32::System::SystemInformation::*;
    let rsmb = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    let n = unsafe { GetSystemFirmwareTable(rsmb, 0, None) } as usize;
    if n < 8 {
        return SmbiosInfo::default();
    }
    let mut buf = vec![0u8; n];
    if unsafe { GetSystemFirmwareTable(rsmb, 0, Some(&mut buf)) } as usize != n {
        return SmbiosInfo::default();
    }
    parse_raw_smbios(&buf[8..], current_year_month())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_struct(ty: u8, fixed: &[u8], strings: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(ty);
        out.push((fixed.len() + 4) as u8);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(fixed);
        if strings.is_empty() {
            out.extend_from_slice(&[0, 0]);
        } else {
            for s in strings {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            out.push(0);
        }
        out
    }

    #[test]
    fn parses_bios_board_and_ram_xmp_single_channel() {
        let mut table = Vec::new();
        // Type 0: vendor=1, version=2, start_seg=0, date=3
        table.extend(build_struct(0, &[1, 2, 0, 0, 3], &["American Megatrends Inc.", "2803", "04/27/2022"]));
        // Type 2: mfr=1, product=2, version=3
        table.extend(build_struct(2, &[1, 2, 3], &["ASUSTeK COMPUTER INC.", "TUF GAMING B550M-PLUS (WI-FI)", "Rev X.0x"]));
        // Type 3: chassis type = 10 (Notebook) em offset 0x05 (index 1 em fixed)
        table.extend(build_struct(3, &[0, 10], &[]));
        // Type 17 (len 0x22 = 34 bytes -> 30 fixed bytes after 4-byte header)
        let mut t17 = vec![0u8; 30];
        // offset 0x0C in struct = index 8 in fixed: size 16384 MB
        t17[8..10].copy_from_slice(&16384u16.to_le_bytes());
        t17[12] = 1; // device_locator (0x10)
        t17[13] = 2; // bank_locator (0x11)
        t17[14] = 0x1A; // DDR4 (0x12)
        t17[17..19].copy_from_slice(&3600u16.to_le_bytes()); // rated (0x15)
        t17[19] = 3; // manufacturer (0x17)
        t17[28..30].copy_from_slice(&2133u16.to_le_bytes()); // configured (0x20)
        table.extend(build_struct(17, &t17, &["DIMM_A1", "P0 CHANNEL A", "Corsair"]));
        let mut t17b = t17.clone();
        t17b[12] = 1;
        table.extend(build_struct(17, &t17b, &["DIMM_A2", "P0 CHANNEL A", "Corsair"]));

        let info = parse_raw_smbios(&table, (2026, 12));
        assert_eq!(info.board_product, "TUF GAMING B550M-PLUS (WI-FI)");
        assert_eq!(info.bios_version, "2803");
        assert_eq!(info.bios_age_months, Some(56));
        assert_eq!(info.modules.len(), 2);
        assert!(info.xmp_disabled());
        assert!(info.is_single_channel());
        assert!(!info.has_mixed_speeds());
        assert_eq!(info.chassis_type, 10);
        assert!(info.is_portable_chassis());
    }
}
