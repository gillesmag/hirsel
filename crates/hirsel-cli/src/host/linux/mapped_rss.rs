pub(crate) fn suffix_rss_kb(pid: u32, suffix: &str) -> Option<(usize, u64)> {
    let smaps = std::fs::read_to_string(format!("/proc/{pid}/smaps")).ok()?;
    let mut matching = false;
    let mut vmas = 0usize;
    let mut rss_kb = 0u64;
    for line in smaps.lines() {
        if line.contains('-')
            && line
                .split_whitespace()
                .nth(1)
                .is_some_and(|perms| perms.len() == 4)
        {
            matching = line.trim_end().ends_with(suffix);
            if matching {
                vmas += 1;
            }
        } else if matching && let Some(rest) = line.strip_prefix("Rss:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
            {
                rss_kb += kb;
            }
        }
    }
    Some((vmas, rss_kb))
}
