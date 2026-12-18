//! K1v V14 (design `stage1-process-containment.md` 9.1, 2.2): cgroup v2 detection only. Prints
//! the kernel release, the cgroup of this process, whether its directory has `cgroup.kill`, the
//! `populated` line of `cgroup.events`, and whether a child cgroup can be created there without
//! privileges (it is removed again right away). Observation only; exits 0. Linux only.

#[cfg(target_os = "linux")]
fn main() {
    use std::fs;
    use std::path::Path;

    let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    println!("V14 kernel release: {}", release.trim());
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    for line in mounts.lines().filter(|l| l.contains("cgroup")) {
        println!("V14 mount: {line}");
    }
    let own = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    println!("V14 /proc/self/cgroup: {}", own.trim().replace('\n', " | "));
    let Some(rel) = own.lines().find_map(|l| l.strip_prefix("0::")) else {
        println!("V14 no cgroup v2 entry (0::) for this process");
        return;
    };
    let dir = Path::new("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
    println!("V14 own cgroup dir: {}", dir.display());
    println!("V14 cgroup.kill present: {}", dir.join("cgroup.kill").exists());
    println!("V14 cgroup.events: {:?}", fs::read_to_string(dir.join("cgroup.events")).map(|s| s.replace('\n', " ")));
    println!("V14 cgroup.controllers: {:?}", fs::read_to_string(dir.join("cgroup.controllers")).map(|s| s.trim().to_string()));
    println!("V14 cgroup.subtree_control: {:?}", fs::read_to_string(dir.join("cgroup.subtree_control")).map(|s| s.trim().to_string()));
    match fs::metadata(&dir) {
        Ok(m) => {
            use std::os::unix::fs::MetadataExt;
            println!("V14 own cgroup dir owner uid {} mode {:o}; our uid {}", m.uid(), m.mode() & 0o7777, uid());
        }
        Err(e) => println!("V14 stat own cgroup dir: {e}"),
    }
    let probe = dir.join(format!("k1v-probe-{}", std::process::id()));
    match fs::create_dir(&probe) {
        Ok(()) => {
            println!("V14 mkdir child cgroup: ok (writable without privileges)");
            println!("V14 child has cgroup.kill: {}", probe.join("cgroup.kill").exists());
            println!("V14 rmdir child cgroup: {:?}", fs::remove_dir(&probe));
        }
        Err(e) => println!("V14 mkdir child cgroup: {e}"),
    }
    let delegate = fs::read_to_string("/sys/kernel/cgroup/delegate").unwrap_or_default();
    println!("V14 /sys/kernel/cgroup/delegate: {}", delegate.split_whitespace().collect::<Vec<_>>().join(" "));
    let features = fs::read_to_string("/sys/kernel/cgroup/features").unwrap_or_default();
    println!("V14 /sys/kernel/cgroup/features: {}", features.split_whitespace().collect::<Vec<_>>().join(" "));
}

#[cfg(target_os = "linux")]
fn uid() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("Uid:").map(|v| v.split_whitespace().next().unwrap_or("").to_string())))
        .and_then(|v| v.parse().ok())
        .unwrap_or(u32::MAX)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("V14 not applicable on this platform (Linux only)");
}
