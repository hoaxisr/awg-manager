import type { SingboxDesyncScanState, SingboxRouterDesyncFields, SingboxRouterOutbound } from '$lib/types';

// Списки значений — из option/desync.go awgm-box awg-1.15.0-alpha.13. Проверку значений и
// сочетаний делает sing-box check при сохранении, форма её не дублирует.
export const DESYNC_PRESETS = ['auto', 'custom', 'split', 'disorder', 'tlsrec', 'fake', 'fake_split', 'oob', 'GT1', 'GT2', 'GT3', 'GT4'];
export const DESYNC_MODES = ['none', 'split', 'disorder', 'tlsrec', 'fake', 'fake_split', 'oob', 'multi_split', 'fake_disorder', 'multi_disorder', 'disoob', 'hostfakesplit'];
export const DESYNC_FOOLING = ['none', 'badseq', 'badack', 'badsum', 'md5', 'md5_badack', 'badseq_badack_badsum', 'datanoack', 'hopbyhop', 'destopt', 'ipfrag', 'ts', 'badtimestamp'];
export const DESYNC_UDP_MODES = ['none', 'quic', 'stun', 'auto'];

/** Состояние формы: всё строками, пустая строка = «не задано, решает пресет». */
type OptionalBool = '' | 'on' | 'off';

export interface DesyncDraft {
	preset: string;
	mode: string;
	split_pos: string;
	fake_sni: string;
	fake_sni_pool: string;
	fake_host: string;
	repeats: string;
	ttl: string;
	fooling: string;
	autottl: OptionalBool;
	tlsrec_first: OptionalBool;
	udp_mode: string;
	udp_ttl: string;
	udp_repeats: string;
	auto_tune: OptionalBool;
	max_attempts: string;
	max_concurrent: string;
	max_entries: string;
	adaptive_ttl: string;
	adaptive_timeout: string;
	tlsrec_pos: string;
	segment_order: string;
	fake_placement: string;
	fake_delay: string;
	fake_tls_random: OptionalBool;
	fake_tls_size: string;
	fake_tls_template: string;
	http_mod: string;
	hostfake_mode: string;
	quic_desync: OptionalBool;
	quic_repeats: string;
	quic_split_pos: string;
	quic_order: string;
	max_buffer: string;
	network_id: string;
	strategy: string;
}

/** Идентификатор стратегии Adaptive `режим:<32 hex>` → `режим·<6 hex>`: варианты режима различимы. */
export const shortStrategy = (id: string) => id.replace(/:([0-9a-f]{6})[0-9a-f]{26}$/, '·$1');

type DesyncSource = SingboxRouterDesyncFields & { strategy?: string };

const bool = (v: boolean | undefined): OptionalBool => v === undefined ? '' : v ? 'on' : 'off';

const str = (n: number | undefined) => (n === undefined ? '' : String(n));

export function desyncDraftFrom(o?: DesyncSource): DesyncDraft {
	const a = o?.adaptive ?? {};
	return {
		preset: o ? (o.preset ?? '') : 'auto',
		mode: o?.mode ?? '',
		split_pos: o?.split_pos ?? '',
		fake_sni: o?.fake_sni ?? '',
		fake_sni_pool: (o?.fake_sni_pool ?? []).join(', '),
		fake_host: o?.fake_host ?? '',
		repeats: str(o?.repeats),
		ttl: str(o?.ttl),
		fooling: o?.fooling ?? '',
		autottl: bool(o?.autottl),
		tlsrec_first: bool(o?.tlsrec_first),
		udp_mode: o?.udp_mode ?? '',
		udp_ttl: str(o?.udp_ttl),
		udp_repeats: str(o?.udp_repeats),
		auto_tune: bool(o?.auto_tune),
		max_attempts: str(a.max_attempts),
		max_concurrent: str(a.max_concurrent),
		max_entries: str(a.max_entries),
		adaptive_ttl: a.ttl ?? '',
		adaptive_timeout: a.timeout ?? '',
		tlsrec_pos: o?.tlsrec_pos ?? '',
		segment_order: o?.segment_order ?? '',
		fake_placement: o?.fake_placement ?? '',
		fake_delay: o?.fake_delay ?? '',
		fake_tls_random: bool(o?.fake_tls_random),
		fake_tls_size: str(o?.fake_tls_size),
		fake_tls_template: o?.fake_tls_template ?? '',
		http_mod: o?.http_mod ?? '',
		hostfake_mode: o?.hostfake_mode ?? '',
		quic_desync: bool(o?.quic_desync),
		quic_repeats: str(o?.quic_repeats),
		quic_split_pos: o?.quic_split_pos ?? '',
		quic_order: o?.quic_order ?? '',
		max_buffer: str(a.max_buffer),
		network_id: a.network_id ?? '',
		strategy: o?.strategy ?? '',
	};
}

/** Черновик → поля outbound'а; пустые не попадают. Бросает на нечисловом вводе. */
export function desyncFieldsFrom(d: DesyncDraft): DesyncSource {
	const out: DesyncSource = {};
	const text = (k: keyof DesyncSource & string, v: string) => {
		if (v.trim()) (out as Record<string, unknown>)[k] = v.trim();
	};
	const int = (name: string, v: string): number | undefined => {
		if (!v.trim()) return undefined;
		const n = Number(v.trim());
		if (!Number.isInteger(n)) throw new Error(`${name}: ${v}`);
		return n;
	};
	text('preset', d.preset);
	text('mode', d.mode);
	text('split_pos', d.split_pos);
	text('fake_sni', d.fake_sni);
	const pool = d.fake_sni_pool.split(',').map((s) => s.trim()).filter(Boolean);
	if (pool.length) out.fake_sni_pool = pool;
	text('fake_host', d.fake_host);
	out.repeats = int('repeats', d.repeats);
	out.ttl = int('ttl', d.ttl);
	text('fooling', d.fooling);
	if (d.autottl) out.autottl = d.autottl === 'on';
	if (d.tlsrec_first) out.tlsrec_first = d.tlsrec_first === 'on';
	text('udp_mode', d.udp_mode);
	out.udp_ttl = int('udp_ttl', d.udp_ttl);
	out.udp_repeats = int('udp_repeats', d.udp_repeats);
	if (d.auto_tune) out.auto_tune = d.auto_tune === 'on';
	text('tlsrec_pos', d.tlsrec_pos);
	text('segment_order', d.segment_order);
	text('fake_placement', d.fake_placement);
	text('fake_delay', d.fake_delay);
	if (d.fake_tls_random) out.fake_tls_random = d.fake_tls_random === 'on';
	out.fake_tls_size = int('fake_tls_size', d.fake_tls_size);
	text('fake_tls_template', d.fake_tls_template);
	text('http_mod', d.http_mod);
	text('hostfake_mode', d.hostfake_mode);
	if (d.quic_desync) out.quic_desync = d.quic_desync === 'on';
	out.quic_repeats = int('quic_repeats', d.quic_repeats);
	text('quic_split_pos', d.quic_split_pos);
	text('quic_order', d.quic_order);
	const adaptive = {
		max_attempts: int('max_attempts', d.max_attempts),
		max_concurrent: int('max_concurrent', d.max_concurrent),
		max_entries: int('max_entries', d.max_entries),
		ttl: d.adaptive_ttl.trim() || undefined,
		timeout: d.adaptive_timeout.trim() || undefined,
		max_buffer: int('max_buffer', d.max_buffer),
		network_id: d.network_id.trim() || undefined,
	};
	if (Object.values(adaptive).some((v) => v !== undefined)) out.adaptive = adaptive;
	text('strategy', d.strategy);
	// undefined при JSON.stringify выпадает сам; чистим и для сравнения черновиков.
	return JSON.parse(JSON.stringify(out));
}

const QUIC_KEYS = ['quic_desync', 'quic_repeats', 'quic_split_pos', 'quic_order'] as const;
const UDP_KEYS = ['udp_mode', 'udp_ttl', 'udp_repeats', ...QUIC_KEYS] as const;

/**
 * Выбор пресета целиком: TCP-поля, Adaptive и strategy сбрасываются (с цепочкой
 * zapret-N форк их отвергает), настройки UDP/QUIC остаются — те, что ядро
 * примет без прежнего пресета.
 */
export function applyDesyncPreset(
	d: DesyncDraft,
	f: { preset: string; mode?: string },
): { draft: DesyncDraft; strategyCleared: boolean } {
	const draft = desyncDraftFrom({ preset: f.preset, mode: f.mode });
	for (const key of UDP_KEYS) Object.assign(draft, { [key]: d[key] });
	// GT1…GT4 — это udp_mode=auto с N fake на дейтаграммах 1..N; с новым пресетом
	// пишем то же явно.
	const gt = /^GT([1-4])$/.exec(d.preset)?.[1];
	if (gt && !draft.udp_mode) {
		draft.udp_mode = 'auto';
		draft.udp_repeats ||= gt;
		draft.strategy = `udp_out_range=1:${gt}`;
	}
	// UDP-ключи без udp_mode, QUIC-ключи без quic/auto форк отвергает.
	if (!draft.udp_mode || draft.udp_mode === 'none') {
		draft.udp_ttl = '';
		draft.udp_repeats = '';
	}
	if (draft.udp_mode !== 'quic' && draft.udp_mode !== 'auto') {
		for (const key of QUIC_KEYS) Object.assign(draft, { [key]: '' });
	}
	return { draft, strategyCleared: d.strategy.trim() !== '' };
}

/**
 * Outbound из формы. Привязку и domain_resolver форма не показывает — берём из
 * редактируемого, иначе сохранение (запись заменяется целиком) их стирает.
 */
export function desyncOutbound(tag: string, d: DesyncDraft, source?: SingboxRouterOutbound): SingboxRouterOutbound {
	const kept: Pick<SingboxRouterOutbound, 'bind_interface' | 'domain_resolver'> = {};
	if (source?.type === 'desync') {
		if (source.bind_interface) kept.bind_interface = source.bind_interface;
		if (source.domain_resolver) kept.domain_resolver = source.domain_resolver;
	}
	return { type: 'desync', tag, ...kept, ...desyncFieldsFrom(d) };
}

/**
 * Outbound desync2 из формы: из черновика берутся только preset, auto_tune и
 * adaptive — прочих ключей v1 ядро у desync2 не знает. profiles и socket форма
 * не правит: переносятся из сохранённого как есть (решение 11), иначе запись
 * (заменяется целиком) их стирает.
 */
export function desync2Outbound(tag: string, d: DesyncDraft, source?: SingboxRouterOutbound): SingboxRouterOutbound {
	const { preset, auto_tune, adaptive } = desyncFieldsFrom(d);
	const out: SingboxRouterOutbound = { type: 'desync2', tag };
	if (source?.type === 'desync2') {
		const { bind_interface, domain_resolver, profiles, socket } = source;
		Object.assign(out, { bind_interface, domain_resolver, profiles, socket });
	}
	Object.assign(out, { preset, auto_tune, adaptive });
	return JSON.parse(JSON.stringify(out));
}

/**
 * Строки подбора для показа: base — все, golden — «без desync» и сработавшие.
 * Законченный golden без находок показывает последний отказ — его причину.
 */
export function desyncScanRows(
	scan: Pick<SingboxDesyncScanState, 'set' | 'running' | 'rows'>,
): SingboxDesyncScanState['rows'] {
	if (scan.set !== 'golden') return scan.rows;
	const shown = scan.rows.filter((r) => r.label === 'none' || r.successes > 0);
	const last = scan.rows.at(-1);
	if (!scan.running && last && !shown.includes(last) && shown.every((r) => r.label === 'none')) shown.push(last);
	return shown;
}
