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
/// row: while the chain is entered first and has all its rules, it is left alone,
/// for an empty one would let queries past the module. `-C` compares, since `-S`
/// shows a rule in other words than the file. The module changes the file before
/// the table, and the script reads it once more after the table, after a removal
/// too: whichever of the two comes last leaves what the file says. A set of lines
/// that was refused is run once more, for the firmware may have been at the table.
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
# The chain is entered first and has every rule of $lines.
whole() {{
    [ "$(nat -S PREROUTING | sed -n 2p)" = '{jump}' ] || return 1
    echo "$lines" | while read -r op rule; do
        [ "$op" != -A ] || nat -C $rule || exit 1
    done
}}
# Runs $lines. A chain that is there and a rule that is not are no failure.
put() {{
    echo "$lines" | while read -r line; do
        case "$line" in
            -[ND]*) nat $line ;;
            -*) nat $line || exit 1 ;;
        esac
    done
}}
lines=$(wanted)
[ -n "$lines" ] || exit 0
whole && exit 0
while :; do
    while [ -n "$lines" ]; do
        put || put
        now=$(wanted)
        [ "$now" = "$lines" ] && exit 0
        lines=$now
    done
    # The module took its rules off meanwhile, and can set them again meanwhile.
    while nat -D PREROUTING -j {CHAIN}; do :; done
    nat -F {CHAIN}
    nat -X {CHAIN}
    lines=$(wanted)
    [ -n "$lines" ] || exit 0
done
"#,
        file = file.display(),
        comm = comm.trim_end(),
        jump = plan::jump(),
    )
}
