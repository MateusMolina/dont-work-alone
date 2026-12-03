//! Names of projects (@project/project-name).

/// The project name for a remote URL: its last two path segments joined by `/`, without a
/// `.git` suffix, for HTTPS, SSH and `host:path` URLs alike. `None` when it has no path.
pub fn name_from_url(url: &str) -> Option<String> {
    let url = url.trim().replace('\\', "/");
    let path = if let Some((_, rest)) = url.split_once("://") {
        // scheme://[user@]host[:port]/path
        rest.split_once('/').map(|(_, p)| p.to_string()).unwrap_or_default()
    } else if let Some((host, rest)) = url.split_once(':') {
        // [user@]host:path, but not a Windows drive (C:/...)
        if host.len() == 1 { url.clone() } else { rest.to_string() }
    } else {
        url.clone()
    };
    let mut segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if let Some(last) = segs.last_mut() {
        *last = last.strip_suffix(".git").unwrap_or(last);
    }
    segs.retain(|s| !s.is_empty());
    let n = segs.len();
    match n {
        0 => None,
        1 => Some(segs[0].to_string()),
        _ => Some(format!("{}/{}", segs[n - 2], segs[n - 1])),
    }
}

#[cfg(test)]
mod tests {
    use super::name_from_url;

    #[test]
    fn urls() {
        let n = |u| name_from_url(u);
        assert_eq!(n("https://github.com/alice/notes.git").as_deref(), Some("alice/notes"));
        assert_eq!(n("https://github.com/alice/notes/").as_deref(), Some("alice/notes"));
        assert_eq!(n("ssh://git@github.com:22/alice/notes.git").as_deref(), Some("alice/notes"));
        assert_eq!(n("git@github.com:alice/notes.git").as_deref(), Some("alice/notes"));
        assert_eq!(n("git@host:notes.git").as_deref(), Some("notes"));
        assert_eq!(n("/srv/git/group/notes.git").as_deref(), Some("group/notes"));
        assert_eq!(n(r"C:\repos\group\notes").as_deref(), Some("group/notes"));
        assert_eq!(n("https://host"), None);
    }
}
