//! `dns-redirect` in the run directory and the hook of the firmware that applies
//! it after a reset of netfilter (B96). The script knows no rule.

use std::path::Path;

use super::plan::{self, CHAIN, Ports};

/// The name of the file in `AWGM_RUN_DIR`.
pub const FILE: &str = "dns-redirect";

/// The name of the hook in `netfilter.d`.
pub const HOOK: &str = "50-awgm-shoes-dns.sh";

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
///
/// The firmware calls it for a table that was not reset too, several times in a
/// row: while the chain is entered first, it is left alone, for an empty one
/// would let queries past the module. The module changes the file before the
/// table, and the script reads it once more after the table: whichever of the
/// two comes last leaves what the file says.
pub fn script(run_dir: &Path, comm: &str) -> String {
    let file = run_dir.join(FILE);
    format!(
        r#"#!/bin/sh
# AWG Manager, shoes: the DNS rules of the module, set again after a reset.
[ "$table" = nat ] && [ "$type" != ip6tables ] || exit 0
PATH="$PATH:/opt/sbin:/opt/bin"
F='{file}'
nat() {{ iptables -w -t nat "$@" 2>/dev/null; }}
# The file of a live module, nothing otherwise.
wanted() {{
    read -r pid 2>/dev/null <"$F" || return
    [ "$(cat "/proc/$pid/comm" 2>/dev/null)" = '{comm}' ] && cat "$F" 2>/dev/null
}}
lines=$(wanted)
[ -n "$lines" ] || exit 0
[ "$(nat -S PREROUTING | sed -n 2p)" = '{jump}' ] && exit 0
while [ -n "$lines" ]; do
    echo "$lines" | while read -r line; do
        case "$line" in -*) nat $line ;; esac
    done
    now=$(wanted)
    [ "$now" = "$lines" ] && exit 0
    lines=$now
done
# The module took its rules off meanwhile.
while nat -D PREROUTING -j {CHAIN}; do :; done
nat -F {CHAIN}
nat -X {CHAIN}
exit 0
"#,
        file = file.display(),
        comm = comm.trim_end(),
        jump = plan::jump(),
    )
}
