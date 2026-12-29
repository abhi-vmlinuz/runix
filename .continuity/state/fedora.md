# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T05:00:39Z
- branch: release/prepare-v0.1.2-beta
- head: 9faaabf Merge pull request #19 from abhi-vmlinuz/fix/log-file-mode
## Changed files (staged or unstaged)
M  Cargo.lock
M  crates/runix-core/Cargo.toml
M  crates/runix/Cargo.toml
M  crates/runixctl/Cargo.toml
## Recent commits
9faaabf Merge pull request #19 from abhi-vmlinuz/fix/log-file-mode
5ecd32b test(log): verify 0644 log mode and update continuity docs
109b486 fix: set persistent log file mode to 0644 (I-101)
8632e3b Merge pull request #18 from abhi-vmlinuz/fix/epoll-eintr-suspend
56664a5 docs(continuity): close I-100 and log I-101 log file mode
3426c86 fix: retry epoll::wait on EINTR during suspend/resume (I-100)
91fbf2c Merge pull request #17 from abhi-vmlinuz/docs/persistent-log-and-p6-issues
1982fff docs(continuity): sync I-099 openresolv and log I-100 lid-resume DRM issue
