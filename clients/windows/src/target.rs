//! Which running app `--private NAME` means. Pure, tested on any OS.

/// Does a window (its process's executable path and its title) match the name
/// the user typed? Executable names match exactly, with or without `.exe`,
/// case-insensitively ("notepad", "Notepad.exe"); otherwise the window title
/// must contain the name ("Untitled - Notepad" for "untitled").
pub fn matches(exe_path: &str, title: &str, wanted: &str) -> Match {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return Match::No;
    }
    let exe = exe_path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    let stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    if exe == wanted || stem == wanted || stem == wanted.strip_suffix(".exe").unwrap_or(&wanted) {
        return Match::Executable;
    }
    if title.to_lowercase().contains(&wanted) {
        return Match::Title;
    }
    Match::No
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    No,
    Title,
    Executable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_beats_title_and_case_is_ignored() {
        let exe = r"C:\Windows\System32\notepad.exe";
        assert_eq!(matches(exe, "Untitled - Notepad", "Notepad"), Match::Executable);
        assert_eq!(matches(exe, "x", "NOTEPAD.EXE"), Match::Executable);
        assert_eq!(matches(r"C:\a\chrome.exe", "Inbox - Mail", "mail"), Match::Title);
        assert_eq!(matches(r"C:\a\chrome.exe", "Inbox", "firefox"), Match::No);
        assert_eq!(matches(exe, "Untitled - Notepad", "  "), Match::No);
        assert!(Match::Executable > Match::Title);
    }
}
