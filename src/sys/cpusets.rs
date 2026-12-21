//! Preferência suave de núcleos da CPU via `SetProcessDefaultCpuSets` (zero injeção, anti-cheat safe).
//! Só oferece/atua em CPUs híbridas Intel (P-cores vs E-cores) ou AMD Dual-CCD (ex.: Ryzen 9 X3D).
//! Nunca usa afinidade rígida (`SetProcessAffinityMask`), permitindo ao escalonador do Windows
//! usar outros núcleos quando o processo realmente precisa sem travar threads auxiliares.

use std::collections::HashMap;
use std::sync::OnceLock;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::SystemInformation::{
    CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
};
use windows::Win32::System::Threading::{
    OpenProcess, SetProcessDefaultCpuSets, PROCESS_SET_LIMITED_INFORMATION,
};

pub const MODE_DEFAULT: u8 = 0;
pub const MODE_PREFERRED: u8 = 1;
pub const MODE_SECONDARY: u8 = 2;
pub const MODE_EFFICIENCY: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuSetEntry {
    pub id: u32,
    pub group: u16,
    pub core_index: u8,
    pub llc_index: u8,
    pub efficiency_class: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalCore {
    #[allow(dead_code)]
    pub group: u16,
    #[allow(dead_code)]
    pub core_index: u8,
    #[allow(dead_code)]
    pub llc_index: u8,
    pub efficiency_class: u8,
    /// Índices lógicos base-0 na ordem de `Snapshot::threads`.
    pub logical_indices: Vec<usize>,
    /// Etiqueta da topologia: `"P"`, `"E"`, `"C0"`, `"C1"` ou `""`.
    pub kind_tag: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopologyKind {
    /// Todos os núcleos compartilham a mesma classe de eficiência e o mesmo cache L3 (ex.: 5800X/7800X3D).
    Uniform,
    /// Núcleos com `EfficiencyClass` diferente (ex.: Intel 12ª–15ª gen P-cores + E-cores).
    Hybrid,
    /// Múltiplos grupos de cache L3 / CCDs (ex.: AMD Ryzen 9 7950X3D/9950X3D/5950X).
    MultiCcd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    pub kind: TopologyKind,
    /// IDs de CPU Set dos P-cores (em `Hybrid`).
    pub p_core_ids: Vec<u32>,
    /// IDs de CPU Set dos E-cores (em `Hybrid`; vazio fora de `Hybrid`).
    pub e_core_ids: Vec<u32>,
    /// IDs de CPU Set do CCD 0 (em `MultiCcd`; nos X3D é o CCD com 3D V-Cache).
    pub ccd0_ids: Vec<u32>,
    /// IDs de CPU Set do CCD 1 (em `MultiCcd`; nos X3D é o CCD de frequência).
    pub ccd1_ids: Vec<u32>,
    /// Núcleos físicos reais agrupados na ordem de enumeração lógica do sistema.
    pub cores: Vec<PhysicalCore>,
    pub total_logical: usize,
    /// Núcleos físicos totais distintos (`(group, core_index)`).
    pub physical_cores: usize,
    /// Núcleos físicos P-cores (em `Hybrid`; 0 fora de `Hybrid`).
    pub p_physical_cores: usize,
}

impl Topology {
    pub fn selectable(&self) -> bool {
        self.kind != TopologyKind::Uniform
    }

    pub fn ids_for_mode(&self, mode: u8) -> Option<&[u32]> {
        match (self.kind, mode) {
            (TopologyKind::Hybrid, MODE_PREFERRED) if !self.p_core_ids.is_empty() => Some(&self.p_core_ids),
            (TopologyKind::Hybrid, MODE_EFFICIENCY) if !self.e_core_ids.is_empty() => Some(&self.e_core_ids),
            (TopologyKind::MultiCcd, MODE_PREFERRED) if !self.ccd0_ids.is_empty() => Some(&self.ccd0_ids),
            (TopologyKind::MultiCcd, MODE_SECONDARY) if !self.ccd1_ids.is_empty() => Some(&self.ccd1_ids),
            _ => None,
        }
    }

    /// Opções em português para o seletor na aba Jogos (passam por `i18n::tr` na UI).
    pub fn mode_labels(&self) -> Vec<&'static str> {
        match self.kind {
            TopologyKind::Uniform => vec!["Padrão do Windows"],
            TopologyKind::Hybrid => vec!["Padrão do Windows", "P-cores (desempenho)"],
            TopologyKind::MultiCcd => vec!["Padrão do Windows", "CCD 0 (3D V-Cache)", "CCD 1 (frequência)"],
        }
    }

    /// Opções de CPU Sets para o gerenciador de processos (inclui E-cores em CPUs híbridas).
    pub fn proc_modes(&self) -> &'static [(u8, &'static str)] {
        match self.kind {
            TopologyKind::Uniform => &[(MODE_DEFAULT, "Padrão do Windows")],
            TopologyKind::Hybrid => &[
                (MODE_DEFAULT, "Padrão do Windows"),
                (MODE_PREFERRED, "P-cores (desempenho)"),
                (MODE_EFFICIENCY, "E-cores (eficiência)"),
            ],
            TopologyKind::MultiCcd => &[
                (MODE_DEFAULT, "Padrão do Windows"),
                (MODE_PREFERRED, "CCD 0 (3D V-Cache)"),
                (MODE_SECONDARY, "CCD 1 (frequência)"),
            ],
        }
    }
}

fn build_physical_cores(
    entries: &[CpuSetEntry],
    kind: TopologyKind,
    max_eff: u8,
    first_llc: Option<(u16, u8)>,
    second_llc: Option<(u16, u8)>,
) -> Vec<PhysicalCore> {
    let mut cores: Vec<PhysicalCore> = Vec::new();
    let mut by_key: HashMap<(u16, u8), usize> = HashMap::new();
    for (idx, e) in entries.iter().enumerate() {
        let key = (e.group, e.core_index);
        if let Some(&pos) = by_key.get(&key) {
            cores[pos].logical_indices.push(idx);
        } else {
            let kind_tag = match kind {
                TopologyKind::Hybrid => {
                    if e.efficiency_class == max_eff {
                        "P"
                    } else {
                        "E"
                    }
                }
                TopologyKind::MultiCcd => {
                    let llc = (e.group, e.llc_index);
                    if Some(llc) == first_llc {
                        "C0"
                    } else if Some(llc) == second_llc {
                        "C1"
                    } else {
                        ""
                    }
                }
                TopologyKind::Uniform => "",
            };
            by_key.insert(key, cores.len());
            cores.push(PhysicalCore {
                group: e.group,
                core_index: e.core_index,
                llc_index: e.llc_index,
                efficiency_class: e.efficiency_class,
                logical_indices: vec![idx],
                kind_tag,
            });
        }
    }
    cores
}

/// Função pura: classifica a topologia a partir da lista crua de `SYSTEM_CPU_SET_INFORMATION`.
pub fn analyze_topology(entries: &[CpuSetEntry]) -> Topology {
    let total_logical = entries.len();
    if entries.is_empty() {
        return Topology {
            kind: TopologyKind::Uniform,
            p_core_ids: Vec::new(),
            e_core_ids: Vec::new(),
            ccd0_ids: Vec::new(),
            ccd1_ids: Vec::new(),
            cores: Vec::new(),
            total_logical: 0,
            physical_cores: 0,
            p_physical_cores: 0,
        };
    }

    let min_eff = entries.iter().map(|e| e.efficiency_class).min().unwrap_or(0);
    let max_eff = entries.iter().map(|e| e.efficiency_class).max().unwrap_or(0);
    if max_eff > min_eff {
        // No Windows, maior EfficiencyClass indica núcleos de maior desempenho (P-cores = 1, E-cores = 0).
        let p_core_ids: Vec<u32> = entries
            .iter()
            .filter(|e| e.efficiency_class == max_eff)
            .map(|e| e.id)
            .collect();
        let e_core_ids: Vec<u32> = entries
            .iter()
            .filter(|e| e.efficiency_class < max_eff)
            .map(|e| e.id)
            .collect();
        let cores = build_physical_cores(entries, TopologyKind::Hybrid, max_eff, None, None);
        let physical_cores = cores.len();
        let p_physical_cores = cores.iter().filter(|c| c.efficiency_class == max_eff).count();
        return Topology {
            kind: TopologyKind::Hybrid,
            p_core_ids,
            e_core_ids,
            ccd0_ids: Vec::new(),
            ccd1_ids: Vec::new(),
            cores,
            total_logical,
            physical_cores,
            p_physical_cores,
        };
    }

    let mut llcs: Vec<(u16, u8)> = entries.iter().map(|e| (e.group, e.llc_index)).collect();
    llcs.sort_unstable();
    llcs.dedup();
    if llcs.len() >= 2 {
        let first = llcs[0];
        let second = llcs[1];
        let ccd0_ids: Vec<u32> = entries
            .iter()
            .filter(|e| (e.group, e.llc_index) == first)
            .map(|e| e.id)
            .collect();
        let ccd1_ids: Vec<u32> = entries
            .iter()
            .filter(|e| (e.group, e.llc_index) == second)
            .map(|e| e.id)
            .collect();
        let cores = build_physical_cores(entries, TopologyKind::MultiCcd, max_eff, Some(first), Some(second));
        let physical_cores = cores.len();
        return Topology {
            kind: TopologyKind::MultiCcd,
            p_core_ids: Vec::new(),
            e_core_ids: Vec::new(),
            ccd0_ids,
            ccd1_ids,
            cores,
            total_logical,
            physical_cores,
            p_physical_cores: 0,
        };
    }

    let cores = build_physical_cores(entries, TopologyKind::Uniform, max_eff, None, None);
    let physical_cores = cores.len();
    Topology {
        kind: TopologyKind::Uniform,
        p_core_ids: Vec::new(),
        e_core_ids: Vec::new(),
        ccd0_ids: Vec::new(),
        ccd1_ids: Vec::new(),
        cores,
        total_logical,
        physical_cores,
        p_physical_cores: 0,
    }
}

/// Consulta `GetSystemCpuSetInformation` sem precisar de Admin.
fn query_system_entries() -> Vec<CpuSetEntry> {
    unsafe {
        let mut needed = 0u32;
        let _ = GetSystemCpuSetInformation(None, 0, &mut needed, None, Some(0));
        if needed == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        let mut cap_bytes = (buf.len() * std::mem::size_of::<u64>()) as u32;
        if !GetSystemCpuSetInformation(
            Some(buf.as_mut_ptr() as *mut SYSTEM_CPU_SET_INFORMATION),
            cap_bytes,
            &mut cap_bytes,
            None,
            Some(0),
        )
        .as_bool()
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut off = 0usize;
        let base = buf.as_ptr() as *const u8;
        let limit = (cap_bytes as usize).min(buf.len() * std::mem::size_of::<u64>());
        while off + std::mem::size_of::<SYSTEM_CPU_SET_INFORMATION>() <= limit {
            let item = std::ptr::read_unaligned(base.add(off) as *const SYSTEM_CPU_SET_INFORMATION);
            let sz = item.Size as usize;
            if sz == 0 || off + sz > limit {
                break;
            }
            if item.Type == CpuSetInformation {
                let cs = item.Anonymous.CpuSet;
                out.push(CpuSetEntry {
                    id: cs.Id,
                    group: cs.Group,
                    core_index: cs.CoreIndex,
                    llc_index: cs.LastLevelCacheIndex,
                    efficiency_class: cs.EfficiencyClass,
                });
            }
            off += sz;
        }
        out
    }
}

/// Topologia de CPU Sets desta máquina (cacheada para o processo inteiro).
/// Em debug, `PRISMA_TEST_CPUSETS=hybrid|ccd` simula a topologia para auditoria visual da UI.
pub fn topology() -> &'static Topology {
    static TOPO: OnceLock<Topology> = OnceLock::new();
    TOPO.get_or_init(|| {
        #[cfg(debug_assertions)]
        if let Ok(kind) = std::env::var("PRISMA_TEST_CPUSETS") {
            if kind.eq_ignore_ascii_case("hybrid") {
                let mut entries = Vec::with_capacity(24);
                for i in 0..16u32 {
                    entries.push(CpuSetEntry {
                        id: 256 + i,
                        group: 0,
                        core_index: (i / 2) as u8,
                        llc_index: 0,
                        efficiency_class: 1,
                    });
                }
                for i in 0..8u32 {
                    entries.push(CpuSetEntry {
                        id: 272 + i,
                        group: 0,
                        core_index: (8 + i) as u8,
                        llc_index: 0,
                        efficiency_class: 0,
                    });
                }
                return analyze_topology(&entries);
            }
            if kind.eq_ignore_ascii_case("ccd") {
                let mut entries = Vec::with_capacity(32);
                for i in 0..16u32 {
                    entries.push(CpuSetEntry {
                        id: 256 + i,
                        group: 0,
                        core_index: (i / 2) as u8,
                        llc_index: 0,
                        efficiency_class: 0,
                    });
                }
                for i in 0..16u32 {
                    entries.push(CpuSetEntry {
                        id: 272 + i,
                        group: 0,
                        core_index: (8 + i / 2) as u8,
                        llc_index: 16,
                        efficiency_class: 0,
                    });
                }
                return analyze_topology(&entries);
            }
        }
        analyze_topology(&query_system_entries())
    })
}

/// Aplica `SetProcessDefaultCpuSets` ao PID do jogo usando `PROCESS_SET_LIMITED_INFORMATION`.
/// Silenciosamente devolve `false` se o jogo tiver anti-cheat que recusa o handle ou em CPU uniforme.
pub fn apply(pid: u32, mode: u8) -> bool {
    if pid == 0 || mode == MODE_DEFAULT || crate::sys::procs::is_protected_pid(pid) {
        return false;
    }
    let topo = topology();
    let Some(ids) = topo.ids_for_mode(mode) else { return false };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SET_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let ok = SetProcessDefaultCpuSets(handle, Some(ids)).as_bool();
        let _ = CloseHandle(handle);
        if ok {
            crate::config::log(&format!("cpusets: pid {pid} modo {mode} ({} núcleos lógicos)", ids.len()));
        }
        ok
    }
}

/// Aplica o modo escolhido de CPU Sets ou limpa a preferência (`MODE_DEFAULT`) de volta ao escalonador do Windows.
pub fn apply_or_reset(pid: u32, mode: u8) -> bool {
    if pid == 0 || crate::sys::procs::is_protected_pid(pid) {
        return false;
    }
    if mode == MODE_DEFAULT {
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_SET_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let ok = SetProcessDefaultCpuSets(handle, None).as_bool();
            let _ = CloseHandle(handle);
            if ok {
                crate::config::log(&format!("cpusets: pid {pid} restaurado para padrão do Windows"));
            }
            return ok;
        }
    }
    apply(pid, mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_uniform_single_ccd_cpu() {
        // Ex.: Ryzen 7 5800X (8C/16T, 1 CCD, mesma EfficiencyClass)
        let entries: Vec<CpuSetEntry> = (0..16)
            .map(|i| CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 0 })
            .collect();
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::Uniform);
        assert!(!topo.selectable());
        assert!(topo.ids_for_mode(MODE_PREFERRED).is_none());
    }

    #[test]
    fn detects_intel_hybrid_p_and_e_cores() {
        // Ex.: Intel Core i9-14900K (8 P-cores / 16T eff=1 + 16 E-cores / 16T eff=0)
        let mut entries = Vec::new();
        for i in 0..16 {
            entries.push(CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 1 });
        }
        for i in 0..16 {
            entries.push(CpuSetEntry { id: 272 + i, group: 0, core_index: (8 + i) as u8, llc_index: 0, efficiency_class: 0 });
        }
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::Hybrid);
        assert!(topo.selectable());
        assert_eq!(topo.p_core_ids.len(), 16);
        assert_eq!(topo.ids_for_mode(MODE_PREFERRED), Some(topo.p_core_ids.as_slice()));
        assert!(topo.ids_for_mode(MODE_SECONDARY).is_none());
    }

    #[test]
    fn detects_amd_dual_ccd_x3d() {
        // Ex.: AMD Ryzen 9 7950X3D (16T em LLC 0 + 16T em LLC 16, mesma EfficiencyClass)
        let mut entries = Vec::new();
        for i in 0..16 {
            entries.push(CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 0 });
        }
        for i in 0..16 {
            entries.push(CpuSetEntry { id: 272 + i, group: 0, core_index: (8 + i / 2) as u8, llc_index: 16, efficiency_class: 0 });
        }
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::MultiCcd);
        assert!(topo.selectable());
        assert_eq!(topo.ccd0_ids.len(), 16);
        assert_eq!(topo.ccd1_ids.len(), 16);
        assert_eq!(topo.ids_for_mode(MODE_PREFERRED), Some(topo.ccd0_ids.as_slice()));
        assert_eq!(topo.ids_for_mode(MODE_SECONDARY), Some(topo.ccd1_ids.as_slice()));
        assert!(topo.ids_for_mode(MODE_DEFAULT).is_none());
    }

    #[test]
    fn live_query_returns_at_least_one_logical_cpu() {
        let entries = query_system_entries();
        assert!(!entries.is_empty());
    }

    #[test]
    fn counts_physical_cores_without_assuming_smt() {
        // Intel Core Ultra 200S / Arrow Lake (8 P-cores sem HT + 16 E-cores)
        let mut entries = Vec::new();
        for i in 0..8 {
            entries.push(CpuSetEntry { id: 256 + i, group: 0, core_index: i as u8, llc_index: 0, efficiency_class: 1 });
        }
        for i in 0..16 {
            entries.push(CpuSetEntry { id: 264 + i, group: 0, core_index: (8 + i) as u8, llc_index: 0, efficiency_class: 0 });
        }
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::Hybrid);
        assert_eq!(topo.p_physical_cores, 8);
        assert_eq!(topo.physical_cores, 24);
    }

    #[test]
    fn hybrid_groups_physical_cores_and_exposes_e_core_efficiency_mode() {
        // 4 P-cores SMT (8T, eff=1) + 4 E-cores (4T, eff=0)
        let mut entries = Vec::new();
        for i in 0..8u32 {
            entries.push(CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 1 });
        }
        for i in 0..4u32 {
            entries.push(CpuSetEntry { id: 264 + i, group: 0, core_index: (4 + i) as u8, llc_index: 0, efficiency_class: 0 });
        }
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::Hybrid);
        assert_eq!(topo.p_core_ids, vec![256, 257, 258, 259, 260, 261, 262, 263]);
        assert_eq!(topo.e_core_ids, vec![264, 265, 266, 267]);
        assert_eq!(topo.ids_for_mode(MODE_EFFICIENCY), Some(topo.e_core_ids.as_slice()));
        // Retrocompatibilidade estrita com aba Jogos/Medidor:
        assert!(topo.ids_for_mode(MODE_SECONDARY).is_none());
        assert_eq!(topo.mode_labels(), vec!["Padrão do Windows", "P-cores (desempenho)"]);
        assert_eq!(topo.proc_modes().len(), 3);
        assert_eq!(topo.proc_modes()[2].0, MODE_EFFICIENCY);

        assert_eq!(topo.cores.len(), 8);
        for (i, c) in topo.cores[..4].iter().enumerate() {
            assert_eq!(c.kind_tag, "P");
            assert_eq!(c.logical_indices, vec![i * 2, i * 2 + 1]);
        }
        for (i, c) in topo.cores[4..].iter().enumerate() {
            assert_eq!(c.kind_tag, "E");
            assert_eq!(c.logical_indices, vec![8 + i]);
        }
    }

    #[test]
    fn dual_ccd_groups_physical_cores_with_c0_c1_tags() {
        let mut entries = Vec::new();
        for i in 0..8u32 {
            entries.push(CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 0 });
        }
        for i in 0..8u32 {
            entries.push(CpuSetEntry { id: 264 + i, group: 0, core_index: (4 + i / 2) as u8, llc_index: 16, efficiency_class: 0 });
        }
        let topo = analyze_topology(&entries);
        assert_eq!(topo.kind, TopologyKind::MultiCcd);
        assert!(topo.e_core_ids.is_empty());
        assert!(topo.ids_for_mode(MODE_EFFICIENCY).is_none());
        assert_eq!(topo.proc_modes().len(), 3);
        assert_eq!(topo.proc_modes()[1].0, MODE_PREFERRED);
        assert_eq!(topo.proc_modes()[2].0, MODE_SECONDARY);
        assert_eq!(topo.cores.len(), 8);
        assert!(topo.cores[..4].iter().all(|c| c.kind_tag == "C0" && c.logical_indices.len() == 2));
        assert!(topo.cores[4..].iter().all(|c| c.kind_tag == "C1" && c.logical_indices.len() == 2));
    }

    #[test]
    fn uniform_and_empty_topologies_have_clean_cores_and_modes() {
        let empty = analyze_topology(&[]);
        assert_eq!(empty.kind, TopologyKind::Uniform);
        assert!(empty.cores.is_empty());
        assert!(empty.e_core_ids.is_empty());
        assert_eq!(empty.proc_modes().len(), 1);

        let entries: Vec<CpuSetEntry> = (0..8u32)
            .map(|i| CpuSetEntry { id: 256 + i, group: 0, core_index: (i / 2) as u8, llc_index: 0, efficiency_class: 0 })
            .collect();
        let topo = analyze_topology(&entries);
        assert_eq!(topo.cores.len(), 4);
        assert!(topo.cores.iter().all(|c| c.kind_tag.is_empty() && c.logical_indices.len() == 2));
        assert_eq!(topo.cores[3].logical_indices, vec![6, 7]);
    }
}
