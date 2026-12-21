//! Formato binário compacto, versionado e protegido por CRC32 para handoff de estado entre o
//! Prisma (`sys::eq`) e o APO (`prisma-apo`), tanto em `estado.bin` quanto na memória mapeada
//! compartilhada entre sessões (`estado.shm`), além da tabela de fluxos SFX ativos (`streams.bin`).

use crate::{Filter, Group, Kind, Profile};

pub const STATE_MAGIC: [u8; 4] = *b"PEQ1";
pub const STATE_VERSION: u32 = 1;
/// Cabeçalho fixo de 24 bytes: magic(4) + version(4) + generation(8) + payload_len(4) + crc32(4).
pub const STATE_HEADER_LEN: usize = 24;
pub const SHARED_STATE_FILE: &str = "estado.shm";
pub const SHARED_STATE_SIZE: usize = 256 * 1024;

pub const STREAM_MAGIC: [u8; 4] = *b"PST1";
pub const STREAM_VERSION: u32 = 1;
pub const MAX_STREAM_SLOTS: usize = 64;
const STREAM_HEADER_LEN: usize = 16;
const STREAM_SLOT_LEN: usize = 32;

const MAX_DEVICES: usize = 128;
const MAX_OVERRIDES: usize = 64;
const MAX_FILTERS: usize = 128;
const MAX_GROUPS: usize = 64;
const MAX_GRAPHIC: usize = 64;

/// CRC32 IEEE 802.3 (polinômio refletido `0xEDB8_8320`), sem dependências externas.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Hash FNV-1a 64-bit estável do GUID do dispositivo (minúsculo, sem chaves).
pub fn guid_hash(guid: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in guid.bytes() {
        let lb = b.to_ascii_lowercase();
        if lb == b'{' || lb == b'}' {
            continue;
        }
        h ^= lb as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Perfil de jogo e perfil normal associados a um aparelho (`guid == ""` = perfil global).
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSlot {
    pub guid: String,
    pub game_profile: Option<Profile>,
    pub device_profile: Option<Profile>,
}

/// Perfil aplicado diretamente a uma instância SFX correlacionada pelo `instance_id`.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamOverride {
    pub instance_id: u32,
    pub profile: Profile,
}

/// Instantâneo completo publicado atomicamente pelo Prisma e lido sem parsing de texto pelo APO.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateSnapshot {
    pub generation: u64,
    pub devices: Vec<DeviceSlot>,
    pub stream_overrides: Vec<StreamOverride>,
}

impl StateSnapshot {
    /// Resolve o perfil efetivo para uma instância SFX `(instance_id, device_guid)`.
    /// Prioridade: 1) override por fluxo -> 2) jogo no aparelho -> 3) perfil do aparelho -> 4) global.
    pub fn resolve(&self, instance_id: u32, device_guid: &str) -> Option<&Profile> {
        if let Some(ov) = self.stream_overrides.iter().find(|o| o.instance_id == instance_id) {
            return Some(&ov.profile);
        }
        if !device_guid.is_empty()
            && let Some(slot) = self.devices.iter().find(|d| d.guid.eq_ignore_ascii_case(device_guid))
        {
            if let Some(g) = &slot.game_profile {
                return Some(g);
            }
            if let Some(p) = &slot.device_profile {
                return Some(p);
            }
        }
        self.devices.iter().find(|d| d.guid.is_empty()).and_then(|d| d.device_profile.as_ref())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(512);
        let dev_count = self.devices.len().min(MAX_DEVICES);
        push_u16(&mut payload, dev_count as u16);
        for d in &self.devices[..dev_count] {
            push_str(&mut payload, &d.guid);
            push_opt_profile(&mut payload, d.game_profile.as_ref());
            push_opt_profile(&mut payload, d.device_profile.as_ref());
        }
        let ov_count = self.stream_overrides.len().min(MAX_OVERRIDES);
        push_u16(&mut payload, ov_count as u16);
        for o in &self.stream_overrides[..ov_count] {
            push_u32(&mut payload, o.instance_id);
            push_profile(&mut payload, &o.profile);
        }

        let mut out = Vec::with_capacity(STATE_HEADER_LEN + payload.len());
        out.extend_from_slice(&STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        // CRC cobre cabeçalho [0..20] + payload.
        let mut crc_input = Vec::with_capacity(20 + payload.len());
        crc_input.extend_from_slice(&out);
        crc_input.extend_from_slice(&payload);
        let sum = crc32(&crc_input);
        out.extend_from_slice(&sum.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<StateSnapshot, &'static str> {
        if bytes.len() < STATE_HEADER_LEN {
            return Err("cabeçalho curto");
        }
        if bytes[0..4] != STATE_MAGIC {
            return Err("assinatura inválida");
        }
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != STATE_VERSION {
            return Err("versão incompatível");
        }
        let generation = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let payload_len = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        let stored_crc = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let end = STATE_HEADER_LEN.checked_add(payload_len).ok_or("tamanho inválido")?;
        if bytes.len() < end || end > SHARED_STATE_SIZE {
            return Err("arquivo truncado");
        }
        // Verifica CRC sobre [0..20] + [24..end] sem alocar.
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes[0..20].iter().chain(&bytes[STATE_HEADER_LEN..end]) {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        if !crc != stored_crc {
            return Err("CRC inválido");
        }

        let mut r = Reader(&bytes[STATE_HEADER_LEN..end]);
        let dev_count = r.u16()? as usize;
        if dev_count > MAX_DEVICES {
            return Err("dispositivos demais");
        }
        let mut devices = Vec::with_capacity(dev_count);
        for _ in 0..dev_count {
            let guid = r.string()?;
            let game_profile = r.opt_profile()?;
            let device_profile = r.opt_profile()?;
            devices.push(DeviceSlot { guid, game_profile, device_profile });
        }
        let ov_count = r.u16()? as usize;
        if ov_count > MAX_OVERRIDES {
            return Err("overrides demais");
        }
        let mut stream_overrides = Vec::with_capacity(ov_count);
        for _ in 0..ov_count {
            let instance_id = r.u32()?;
            let profile = r.profile()?;
            stream_overrides.push(StreamOverride { instance_id, profile });
        }
        Ok(StateSnapshot { generation, devices, stream_overrides })
    }
}

/// Lê apenas `(generation, total_len)` dos primeiros 24 bytes sem alocar nem decodificar o corpo.
pub fn peek_generation(header: &[u8]) -> Option<(u64, usize)> {
    if header.len() < STATE_HEADER_LEN || header[0..4] != STATE_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if version != STATE_VERSION {
        return None;
    }
    let generation = u64::from_le_bytes(header[8..16].try_into().ok()?);
    let payload_len = u32::from_le_bytes([header[16], header[17], header[18], header[19]]) as usize;
    let total = STATE_HEADER_LEN.checked_add(payload_len)?;
    (total <= SHARED_STATE_SIZE).then_some((generation, total))
}

fn kind_to_u8(k: Kind) -> u8 {
    match k {
        Kind::Peak => 0,
        Kind::LowShelf => 1,
        Kind::HighShelf => 2,
        Kind::LowPass => 3,
        Kind::HighPass => 4,
        Kind::Notch => 5,
        Kind::BandPass => 6,
        Kind::AllPass => 7,
        Kind::LowShelf6dB => 8,
        Kind::HighShelf6dB => 9,
    }
}

fn kind_from_u8(v: u8) -> Result<Kind, &'static str> {
    Ok(match v {
        0 => Kind::Peak,
        1 => Kind::LowShelf,
        2 => Kind::HighShelf,
        3 => Kind::LowPass,
        4 => Kind::HighPass,
        5 => Kind::Notch,
        6 => Kind::BandPass,
        7 => Kind::AllPass,
        8 => Kind::LowShelf6dB,
        9 => Kind::HighShelf6dB,
        _ => return Err("tipo de filtro inválido"),
    })
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_str(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    let len = b.len().min(u16::MAX as usize);
    push_u16(out, len as u16);
    out.extend_from_slice(&b[..len]);
}
fn push_filter(out: &mut Vec<u8>, f: &Filter) {
    out.push(u8::from(f.on));
    out.push(kind_to_u8(f.kind));
    push_f64(out, f.freq);
    push_f64(out, f.gain_db);
    push_f64(out, f.q);
}
fn push_profile(out: &mut Vec<u8>, p: &Profile) {
    push_f64(out, p.preamp_db);
    let flags = u8::from(p.auto_preamp) | (u8::from(p.protect) << 1) | (u8::from(p.limiter) << 2);
    out.push(flags);
    out.push(p.loudness.min(100));
    out.push(p.crossfeed.min(100));
    push_f64(out, p.bass_mgmt_hz);

    let g_len = p.graphic.len().min(MAX_GRAPHIC);
    push_u16(out, g_len as u16);
    for &v in &p.graphic[..g_len] {
        push_f64(out, v);
    }
    let f_len = p.filters.len().min(MAX_FILTERS);
    push_u16(out, f_len as u16);
    for f in &p.filters[..f_len] {
        push_filter(out, f);
    }
    let gr_len = p.groups.len().min(MAX_GROUPS);
    push_u16(out, gr_len as u16);
    for g in &p.groups[..gr_len] {
        let ch_len = g.channels.len().min(32);
        push_u16(out, ch_len as u16);
        for c in &g.channels[..ch_len] {
            push_str(out, c);
        }
        push_f64(out, g.gain_db);
        push_f64(out, g.delay_ms);
        let gf_len = g.filters.len().min(MAX_FILTERS);
        push_u16(out, gf_len as u16);
        for f in &g.filters[..gf_len] {
            push_filter(out, f);
        }
    }
}
fn push_opt_profile(out: &mut Vec<u8>, p: Option<&Profile>) {
    match p {
        Some(p) => {
            out.push(1);
            push_profile(out, p);
        }
        None => out.push(0),
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        if self.0.len() < n {
            return Err("fim inesperado");
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, &'static str> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, &'static str> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f64(&mut self) -> Result<f64, &'static str> {
        let b = self.take(8)?;
        let v = f64::from_le_bytes(b.try_into().unwrap());
        if v.is_finite() { Ok(v) } else { Err("float não finito") }
    }
    fn string(&mut self) -> Result<String, &'static str> {
        let len = self.u16()? as usize;
        if len > 256 {
            return Err("texto longo demais");
        }
        let b = self.take(len)?;
        std::str::from_utf8(b).map(str::to_string).map_err(|_| "UTF-8 inválido")
    }
    fn filter(&mut self) -> Result<Filter, &'static str> {
        let on = self.u8()? != 0;
        let kind = kind_from_u8(self.u8()?)?;
        let freq = self.f64()?;
        let gain_db = self.f64()?;
        let q = self.f64()?;
        if freq <= 0.0 || q <= 0.0 {
            return Err("filtro inválido");
        }
        Ok(Filter { on, kind, freq, gain_db, q })
    }
    fn profile(&mut self) -> Result<Profile, &'static str> {
        let preamp_db = self.f64()?;
        let flags = self.u8()?;
        let loudness = self.u8()?.min(100);
        let crossfeed = self.u8()?.min(100);
        let bass_mgmt_hz = self.f64()?;
        let g_len = self.u16()? as usize;
        if g_len > MAX_GRAPHIC {
            return Err("gráfico longo demais");
        }
        let mut graphic = Vec::with_capacity(g_len);
        for _ in 0..g_len {
            graphic.push(self.f64()?);
        }
        let f_len = self.u16()? as usize;
        if f_len > MAX_FILTERS {
            return Err("filtros demais");
        }
        let mut filters = Vec::with_capacity(f_len);
        for _ in 0..f_len {
            filters.push(self.filter()?);
        }
        let gr_len = self.u16()? as usize;
        if gr_len > MAX_GROUPS {
            return Err("grupos demais");
        }
        let mut groups = Vec::with_capacity(gr_len);
        for _ in 0..gr_len {
            let ch_len = self.u16()? as usize;
            if ch_len > 32 {
                return Err("canais demais");
            }
            let mut channels = Vec::with_capacity(ch_len);
            for _ in 0..ch_len {
                channels.push(self.string()?);
            }
            let gain_db = self.f64()?;
            let delay_ms = self.f64()?.clamp(0.0, crate::MAX_DELAY_MS);
            let gf_len = self.u16()? as usize;
            if gf_len > MAX_FILTERS {
                return Err("filtros de grupo demais");
            }
            let mut gfilters = Vec::with_capacity(gf_len);
            for _ in 0..gf_len {
                gfilters.push(self.filter()?);
            }
            groups.push(Group { channels, gain_db, delay_ms, filters: gfilters });
        }
        Ok(Profile {
            preamp_db,
            auto_preamp: flags & 1 != 0,
            protect: flags & 2 != 0,
            limiter: flags & 4 != 0,
            loudness,
            crossfeed,
            bass_mgmt_hz: if bass_mgmt_hz >= 20.0 { bass_mgmt_hz.clamp(20.0, 250.0) } else { 0.0 },
            graphic,
            filters,
            groups,
        })
    }
    fn opt_profile(&mut self) -> Result<Option<Profile>, &'static str> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.profile()?)),
            _ => Err("flag de perfil inválido"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tabela de fluxos SFX ativos (`streams.bin`) para correlação de EQ por aplicativo

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSlot {
    pub instance_id: u32,
    pub active: bool,
    pub device_guid_hash: u64,
    pub lock_qpc_ms: u64,
    pub pid_hint: u32,
    pub sample_rate: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamTable {
    pub seq: u64,
    pub slots: [StreamSlot; MAX_STREAM_SLOTS],
}

impl Default for StreamTable {
    fn default() -> Self {
        StreamTable { seq: 0, slots: [StreamSlot::default(); MAX_STREAM_SLOTS] }
    }
}

impl StreamTable {
    pub fn upsert(&mut self, slot: StreamSlot) {
        self.seq = self.seq.wrapping_add(1);
        if let Some(s) = self.slots.iter_mut().find(|s| s.instance_id == slot.instance_id) {
            *s = slot;
            return;
        }
        if let Some(s) = self.slots.iter_mut().find(|s| !s.active) {
            *s = slot;
            return;
        }
        // Todos ocupados: substitui o mais antigo.
        if let Some(s) = self.slots.iter_mut().min_by_key(|s| s.lock_qpc_ms) {
            *s = slot;
        }
    }

    pub fn deactivate(&mut self, instance_id: u32) {
        self.seq = self.seq.wrapping_add(1);
        for s in &mut self.slots {
            if s.instance_id == instance_id {
                s.active = false;
            }
        }
    }

    pub fn active_slots(&self) -> Vec<StreamSlot> {
        self.slots.iter().copied().filter(|s| s.active && s.instance_id != 0).collect()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(STREAM_HEADER_LEN + MAX_STREAM_SLOTS * STREAM_SLOT_LEN);
        out.extend_from_slice(&STREAM_MAGIC);
        out.extend_from_slice(&STREAM_VERSION.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        for s in &self.slots {
            out.extend_from_slice(&s.instance_id.to_le_bytes());
            out.extend_from_slice(&u32::from(s.active).to_le_bytes());
            out.extend_from_slice(&s.device_guid_hash.to_le_bytes());
            out.extend_from_slice(&s.lock_qpc_ms.to_le_bytes());
            out.extend_from_slice(&s.pid_hint.to_le_bytes());
            out.extend_from_slice(&s.sample_rate.to_le_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<StreamTable, &'static str> {
        let need = STREAM_HEADER_LEN + MAX_STREAM_SLOTS * STREAM_SLOT_LEN;
        if bytes.len() < need || bytes[0..4] != STREAM_MAGIC {
            return Err("tabela de fluxos inválida");
        }
        let ver = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if ver != STREAM_VERSION {
            return Err("versão de fluxos incompatível");
        }
        let seq = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let mut slots = [StreamSlot::default(); MAX_STREAM_SLOTS];
        for (i, slot) in slots.iter_mut().enumerate() {
            let o = STREAM_HEADER_LEN + i * STREAM_SLOT_LEN;
            slot.instance_id = u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
            slot.active = u32::from_le_bytes(bytes[o + 4..o + 8].try_into().unwrap()) != 0;
            slot.device_guid_hash = u64::from_le_bytes(bytes[o + 8..o + 16].try_into().unwrap());
            slot.lock_qpc_ms = u64::from_le_bytes(bytes[o + 16..o + 24].try_into().unwrap());
            slot.pid_hint = u32::from_le_bytes(bytes[o + 24..o + 28].try_into().unwrap());
            slot.sample_rate = u32::from_le_bytes(bytes[o + 28..o + 32].try_into().unwrap());
        }
        Ok(StreamTable { seq, slots })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estado_binario_ida_e_volta_e_corrupcao() {
        let mut p = Profile::parse(
            "preamp=-3.5\nauto_preamp=sim\nprotecao=sim\nloudness=45\ncrossfeed=30\nbass_mgmt=80\n\
             Filter 1: ON PK Fc 1000 Hz Gain 4 dB Q 1.5\nFilter 2: ON NO Fc 60 Hz Q 10\n\
             Filter 3: ON LS 6dB Fc 100 Hz Gain 3 dB\n[LFE] ganho=2 atraso=4\n",
        )
        .unwrap();
        p.graphic = vec![1.0; 10];
        let snap = StateSnapshot {
            generation: 42,
            devices: vec![DeviceSlot { guid: "ab12-cd34".into(), game_profile: Some(p.clone()), device_profile: Some(Profile::default()) }],
            stream_overrides: vec![StreamOverride { instance_id: 7, profile: p.clone() }],
        };
        let mut bytes = snap.encode();
        assert_eq!(peek_generation(&bytes), Some((42, bytes.len())));
        let back = StateSnapshot::decode(&bytes).unwrap();
        assert_eq!(back, snap);
        assert_eq!(back.resolve(7, "other"), Some(&p));
        assert_eq!(back.resolve(99, "ab12-cd34"), Some(&p));

        // 1 bit corrompido no payload -> falha de CRC garantida.
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        assert_eq!(StateSnapshot::decode(&bytes).unwrap_err(), "CRC inválido");
    }

    #[test]
    fn tabela_de_fluxos_ida_e_volta() {
        let mut t = StreamTable::default();
        t.upsert(StreamSlot { instance_id: 3, active: true, device_guid_hash: guid_hash("ab12"), lock_qpc_ms: 12345, pid_hint: 0, sample_rate: 48_000 });
        t.upsert(StreamSlot { instance_id: 4, active: true, device_guid_hash: guid_hash("{AB12}"), lock_qpc_ms: 12400, pid_hint: 0, sample_rate: 48_000 });
        assert_eq!(t.active_slots().len(), 2);
        assert_eq!(t.active_slots()[0].device_guid_hash, t.active_slots()[1].device_guid_hash);
        t.deactivate(3);
        let decoded = StreamTable::decode(&t.encode()).unwrap();
        assert_eq!(decoded.active_slots().len(), 1);
        assert_eq!(decoded.active_slots()[0].instance_id, 4);
    }
}
