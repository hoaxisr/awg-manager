// Слова к проверкам ядра (rust/crates/awgm-core/src/diag/{router,tunnel}.rs): название и что вышло.
import type { DiagCheck } from '$lib/api/diagnostics';
import { m } from '$lib/i18n';
import { formatMs, formatRelativeTime } from '$lib/utils/format';

const TITLES: Record<string, () => string> = {
	wan: m.diag_wan,
	clock: m.diag_clock,
	ndms: m.diag_ndms,
	save: m.diag_save,
	kmod: m.diag_kmod,
	routes: m.diag_routes,
	state: m.diag_state,
	server: m.diag_server,
	route: m.diag_route,
	link: m.diag_link,
	handshake: m.diag_handshake,
	mtu: m.diag_mtu,
	rpFilter: m.diag_rp_filter,
};

type Args = NonNullable<DiagCheck['args']>;

const text = (args: Args, key: string) => String(args[key] ?? '');
const ms = (args: Args) => formatMs(Number(args.ms));
const ago = (args: Args) => formatRelativeTime(new Date(Date.now() - Number(args.sec) * 1000));
const error = (args: Args) => text(args, 'error');

const RESULTS: Record<string, (args: Args) => string> = {
	'wan.answers': (a) => m.diag_wan_answers({ wan: text(a, 'wan'), ms: ms(a) }),
	'wan.none': m.diag_wan_none,
	'wan.noDevice': (a) => m.diag_wan_no_device({ wan: text(a, 'wan') }),
	'wan.noAnswer': (a) => m.diag_wan_no_answer({ wan: text(a, 'wan'), error: error(a) }),
	'clock.exact': m.diag_clock_exact,
	'clock.skewed': (a) => m.diag_clock_skewed({ sec: text(a, 'sec') }),
	'clock.noAnswer': m.diag_clock_no_answer,
	'ndms.answers': (a) => m.diag_ndms_answers({ ms: ms(a) }),
	'ndms.noAnswer': error,
	'save.saved': m.diag_save_saved,
	'save.saving': m.diag_save_saving,
	'save.failed': (a) => m.diag_save_failed({ error: error(a) }),
	'kmod.loaded': (a) => m.diag_kmod_loaded({ version: text(a, 'version') }),
	'kmod.old': (a) => m.diag_kmod_old({ loaded: text(a, 'loaded'), disk: text(a, 'disk') }),
	'kmod.missing': m.diag_kmod_missing,
	'routes.clean': m.diag_routes_clean,
	'routes.leak': (a) => m.diag_routes_leak({ tunnel: text(a, 'tunnel') }),
	'routes.stray': (a) => m.diag_routes_stray({ tunnel: text(a, 'tunnel'), route: text(a, 'route') }),
	'routes.unread': error,
	'state.running': m.diag_state_running,
	'state.starting': m.diag_state_starting,
	'state.external': m.diag_state_external,
	'state.stopped': m.diag_state_stopped,
	'state.off': m.diag_state_off,
	'state.error': error,
	'server.resolved': (a) => text(a, 'address'),
	'server.unresolved': (a) => m.diag_server_unresolved({ error: error(a) }),
	'route.via': (a) => m.diag_route_via({ device: text(a, 'device') }),
	'route.loop': m.diag_route_loop,
	'route.none': (a) => m.diag_route_none({ error: error(a) }),
	'route.unread': m.diag_unread,
	'link.answers': (a) => m.diag_link_answers({ ms: ms(a) }),
	'link.noAnswer': error,
	'link.notRunning': m.diag_link_not_running,
	'handshake.fresh': ago,
	'handshake.old': (a) => m.diag_handshake_old({ ago: ago(a) }),
	'handshake.none': m.diag_handshake_none,
	'mtu.same': (a) => text(a, 'mtu'),
	'mtu.differs': (a) => m.diag_mtu_differs({ mtu: text(a, 'mtu'), want: text(a, 'want') }),
	'mtu.unread': m.diag_unread,
	'rpFilter.open': m.diag_rp_filter_open,
	'rpFilter.strict': m.diag_rp_filter_strict,
};

/** Незнакомое (ядро новее страницы) — как прислано. */
export const title = ({ id }: DiagCheck): string => TITLES[id]?.() ?? id;
export const result = ({ id, code, args }: DiagCheck): string => RESULTS[`${id}.${code}`]?.(args ?? {}) ?? code;
