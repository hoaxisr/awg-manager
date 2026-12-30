//! `dns-redirect` in the run directory and the hook of the firmware that applies
//! it after a reset of netfilter (B96). The script knows no rule.

use std::path::Path;

use super::plan::{self, Ports};

/// The name of the file in `AWGM_RUN_DIR`.
pub const FILE: &str = "dns-redirect";

/// The file: the pid of the module, then the lines to apply.
pub fn file(pid: u32, ports: &Ports) -> String {
    let mut text = format!("{pid}\n");
    for line in plan::setup(ports) {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// The text of the hook. `comm` is what `/proc/<pid>/comm` says of the module:
/// without it the pid of a module that is gone, taken by another process, would
/// bring a rule back that leads nowhere. Neither argument is from outside.
pub fn script(run_dir: &Path, comm: &str) -> String {
    let file = run_dir.join(FILE);
    format!(
        r#"#!/bin/sh
# AWG Manager, shoes: the DNS rules of the module, set again after a reset.
[ "$table" = nat ] && [ "$type" != ip6tables ] || exit 0
PATH="$PATH:/opt/sbin:/opt/bin"
F='{file}'
[ -r "$F" ] || exit 0
{{
    read -r pid
    [ "$(cat "/proc/$pid/comm" 2>/dev/null)" = '{comm}' ] || exit 0
    while read -r line; do
        iptables -w -t nat $line 2>/dev/null
    done
}} <"$F"
exit 0
"#,
        file = file.display(),
        comm = comm.trim_end(),
    )
}
