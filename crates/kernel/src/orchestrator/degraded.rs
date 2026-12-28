//! What a member's terminal says when it was started without the containment that knows every process of
//! its tree (platforms.md 22): once when it starts, and once when it has ended, because then nobody can
//! say that everything it started has ended too.

/// How every such line begins; they are the kernel's, not the member's ([`super::cleaner`]).
pub(super) const MARK: &str = "[降级启动]";

pub(super) fn started() -> String {
    format!(
        "\r\n\x1b[33m{MARK}\x1b[0m 系统没能给它完整的进程收容，这次先这样运行。停止它时会尽量结束它启动的其他进程，但不能保证一个不剩。\r\n"
    )
}

/// Only of a run whose main process has ended.
pub(super) fn ended() -> String {
    format!("\r\n\x1b[33m{MARK}\x1b[0m 主进程已结束；这次是降级启动的，没能确认它启动的其他进程都退出了。\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::{cleaner, delivery_check, parse::opencode_text, text::strip_csi};

    #[test]
    fn the_lines_are_the_kernels_and_never_the_members_answer() {
        let (started, ended) = (strip_csi(&started()), strip_csi(&ended()));
        assert!(started.trim().starts_with(MARK) && ended.trim().starts_with(MARK));
        assert!(!format!("{started}{ended}").contains("已确认"));
        assert_eq!(cleaner::filter_noise(&format!("{started}答案{ended}").replace('\r', "")).trim(), "答案");
        // A delivery of nothing but these lines is still an empty one.
        assert!(!delivery_check::substantive(&format!("{started}{ended}")));
        assert!(delivery_check::substantive(&format!("{started}都写好了，请看文件{ended}")));
        let log = format!("> build · m\n{started}这里是完整的答案，请看。{ended}").replace('\r', "");
        assert!(!opencode_text::extract(&log).unwrap_or_default().contains(MARK));
    }
}
