//! High-speed fuzzy process search powered by `nucleo-matcher`.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rustc_hash::FxHashSet;

use crate::inspector::network::parse_port_query;
use crate::process::types::ProcessInfo;

/// Which process attribute produced the highest fuzzy match score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMatchField {
    Name,
    Pid,
    Description,
    ExePath,
    Port,
}

/// Ranked fuzzy search match referencing an index in the source process slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSearchMatch {
    /// Index into `&[ProcessInfo]`.
    pub index: usize,
    /// Relevance score (higher is better).
    pub score: u32,
    /// Primary matched field.
    pub matched_field: SearchMatchField,
    /// Character highlight indices within `ProcessInfo::name` when `Name` matched.
    pub name_indices: Vec<u32>,
}

/// Reusable fuzzy searcher over process lists.
pub struct ProcessSearcher {
    matcher: Matcher,
    utf32_buf: Vec<char>,
}

impl ProcessSearcher {
    /// Creates a new fuzzy searcher configured for path/identifier matching.
    #[must_use]
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            utf32_buf: Vec::with_capacity(256),
        }
    }

    /// Searches `processes` for `query`, returning matches sorted by descending score.
    ///
    /// Empty or whitespace-only queries return all processes in their original order with score `0`.
    pub fn search(&mut self, processes: &[ProcessInfo], query: &str) -> Vec<ProcessSearchMatch> {
        self.search_with_ports(processes, query, None)
    }

    /// Searches `processes` for `query`, additionally supporting `:PORT` / `port:PORT` queries
    /// when `port_match_pids` supplies the live set of PIDs owning matching TCP/UDP sockets.
    pub fn search_with_ports(
        &mut self,
        processes: &[ProcessInfo],
        query: &str,
        port_match_pids: Option<&FxHashSet<u32>>,
    ) -> Vec<ProcessSearchMatch> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return (0..processes.len())
                .map(|index| ProcessSearchMatch {
                    index,
                    score: 0,
                    matched_field: SearchMatchField::Name,
                    name_indices: Vec::new(),
                })
                .collect();
        }

        // Dedicated `:PORT` / `port:PORT` search mode: returns processes owning sockets on that port.
        if parse_port_query(trimmed).is_some() {
            let Some(pids) = port_match_pids else {
                return Vec::new();
            };
            return processes
                .iter()
                .enumerate()
                .filter(|(_, p)| pids.contains(&p.pid))
                .map(|(index, _)| ProcessSearchMatch {
                    index,
                    score: u32::MAX / 2,
                    matched_field: SearchMatchField::Port,
                    name_indices: Vec::new(),
                })
                .collect();
        }

        let pattern = Pattern::new(
            trimmed,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let numeric_query: Option<u32> = trimmed.parse().ok();
        let mut results = Vec::new();
        let mut indices_buf = Vec::new();

        for (index, proc) in processes.iter().enumerate() {
            let mut best_score: Option<(u32, SearchMatchField, Vec<u32>)> = None;

            // Exact PID match receives top boost.
            if let Some(q_pid) = numeric_query
                && proc.pid == q_pid
            {
                best_score = Some((u32::MAX / 2, SearchMatchField::Pid, Vec::new()));
            }

            // Match process image name (with highlight indices).
            indices_buf.clear();
            let haystack = Utf32Str::new(&proc.name, &mut self.utf32_buf);
            if let Some(score) = pattern.indices(haystack, &mut self.matcher, &mut indices_buf) {
                let boosted = score.saturating_add(100);
                if best_score.as_ref().is_none_or(|b| boosted > b.0) {
                    best_score = Some((boosted, SearchMatchField::Name, indices_buf.clone()));
                }
            }

            // Match PID string prefix/fuzzy.
            let pid_str = proc.pid.to_string();
            let pid_hay = Utf32Str::new(&pid_str, &mut self.utf32_buf);
            if let Some(score) = pattern.score(pid_hay, &mut self.matcher)
                && best_score.as_ref().is_none_or(|b| score > b.0)
            {
                best_score = Some((score, SearchMatchField::Pid, Vec::new()));
            }

            // Match file description & executable path from metadata if cached.
            if let Some(meta) = &proc.metadata {
                if let Some(desc) = &meta.file_description {
                    let hay = Utf32Str::new(desc, &mut self.utf32_buf);
                    if let Some(score) = pattern.score(hay, &mut self.matcher) {
                        let boosted = score.saturating_add(40);
                        if best_score.as_ref().is_none_or(|b| boosted > b.0) {
                            best_score = Some((boosted, SearchMatchField::Description, Vec::new()));
                        }
                    }
                }
                if let Some(path) = &meta.exe_path {
                    let s = path.to_string_lossy();
                    let hay = Utf32Str::new(&s, &mut self.utf32_buf);
                    if let Some(score) = pattern.score(hay, &mut self.matcher)
                        && best_score.as_ref().is_none_or(|b| score > b.0)
                    {
                        best_score = Some((score, SearchMatchField::ExePath, Vec::new()));
                    }
                }
            }

            if let Some((score, matched_field, name_indices)) = best_score {
                results.push(ProcessSearchMatch {
                    index,
                    score,
                    matched_field,
                    name_indices,
                });
            }
        }

        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.index.cmp(&b.index)));
        results
    }
}

impl Default for ProcessSearcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::types::{ProcessCategory, ProcessMetadata, ProcessStatus};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn sample_proc(pid: u32, name: &str, desc: Option<&str>, path: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: 0,
            create_time_100ns: 1,
            session_id: 1,
            name: Arc::from(name),
            cpu_percent: 0.0,
            cpu_time_100ns: 0,
            memory_private_bytes: 0,
            memory_working_set_bytes: 0,
            memory_peak_working_set_bytes: 0,
            memory_commit_bytes: 0,
            page_fault_count: 0,
            disk_read_bytes_per_sec: 0,
            disk_write_bytes_per_sec: 0,
            disk_other_bytes_per_sec: 0,
            total_read_bytes: 0,
            total_write_bytes: 0,
            handle_count: 0,
            thread_count: 1,
            base_priority: 8,
            status: ProcessStatus::Running,
            has_visible_window: false,
            category: ProcessCategory::Background,
            username: None,
            is_elevated: None,
            metadata: Some(Arc::new(ProcessMetadata {
                exe_path: path.map(PathBuf::from),
                file_description: desc.map(str::to_string),
                ..ProcessMetadata::default()
            })),
        }
    }

    #[test]
    fn fuzzy_matches_name_pid_and_description() {
        let procs = vec![
            sample_proc(
                1234,
                "firefox.exe",
                Some("Firefox Browser"),
                Some(r"C:\Program Files\Mozilla\firefox.exe"),
            ),
            sample_proc(
                5678,
                "svchost.exe",
                Some("Host Process for Windows Services"),
                Some(r"C:\Windows\System32\svchost.exe"),
            ),
            sample_proc(
                9012,
                "Code.exe",
                Some("Visual Studio Code"),
                Some(r"C:\Users\dev\Code.exe"),
            ),
        ];
        let mut searcher = ProcessSearcher::new();

        // Empty query returns all.
        assert_eq!(searcher.search(&procs, "   ").len(), 3);

        // Fuzzy subsequence match.
        let m = searcher.search(&procs, "ffx");
        assert_eq!(m.len(), 1);
        assert_eq!(&*procs[m[0].index].name, "firefox.exe");
        assert!(!m[0].name_indices.is_empty());

        // Exact PID match ranks first.
        let m = searcher.search(&procs, "5678");
        assert!(!m.is_empty());
        assert_eq!(procs[m[0].index].pid, 5678);
        assert_eq!(m[0].matched_field, SearchMatchField::Pid);

        // Description match.
        let m = searcher.search(&procs, "Visual Studio");
        assert_eq!(m.len(), 1);
        assert_eq!(&*procs[m[0].index].name, "Code.exe");

        // Port query (`:3000`, `port:3000`) matches PIDs from live socket set.
        let mut port_pids = FxHashSet::default();
        port_pids.insert(9012);
        let m = searcher.search_with_ports(&procs, ":3000", Some(&port_pids));
        assert_eq!(m.len(), 1);
        assert_eq!(procs[m[0].index].pid, 9012);
        assert_eq!(m[0].matched_field, SearchMatchField::Port);

        let m2 = searcher.search_with_ports(&procs, "port:3000", Some(&port_pids));
        assert_eq!(m2.len(), 1);
        assert_eq!(procs[m2[0].index].pid, 9012);
    }
}
