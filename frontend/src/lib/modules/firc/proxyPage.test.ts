import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { headersOf, headersText } from '$lib/utils/headerText';
import { excludeOf, rowsOf } from './nodeRows';
import { live, node, tunnel } from './fixtures.test-helper';
import { usageOf } from './subUsage';
import { TUNE_FIELDS, tuned, tuneId, tuneShown } from './tunnelFields';
import { same } from './tunnelSame';
import { byLatency, byOrder, restarts, setMinimum, setSlow } from './tunnelSelect';
import { sourceProblem, sourceRows } from './tunnelSources';
import { loops, parseUplink, uplinkOptions, uplinkValue } from './uplinkChoice';

const chk = (handshakeMs: number, firstByteMs: number, at = 100) => ({ handshakeMs, firstByteMs, at });
const sources = (live_?: Parameters<typeof rowsOf>[1]) => live_ ?? { live: undefined, preview: [], probes: {} };

describe('строки узлов страницы', () => {
	const t = tunnel('t', { exclude: ['off'] });
	const state = live('t', {
		nodes: [
			node('NL-1', 'active', { check: chk(40, 54), speed: { mbps: 12 } }),
			node('off', 'active'),
			node('x', 'excluded'),
			node('dead', 'down', { since: 100, check: { why: 'node http://h/s', code: 'tcp_timeout', at: 100 } }),
			node('skip', 'skipped', { skipReason: 'no http://h/s' }),
		],
	});
	const rows = (probes = {}) => Object.fromEntries(rowsOf(t, { ...sources(), live: state, probes }, 520).map((r) => [r.key, r]));

	// Мутации: выключатель по состоянию туннеля, а не по сохранённому; терять «несёт трафик»; сырая причина.
	it('takes the switch from the saved tunnel and words the state', () => {
		const r = rows();
		expect(r['NL-1']).toMatchObject({ flag: 'NL', ms: 94, mbps: 12, on: true, carries: true, dot: 'success' });
		expect(r.off).toMatchObject({ on: false, dot: 'muted', state: m.m_proxy_node_excluded() });
		expect(r.x.state).toBe(m.m_proxy_node_reserve());
		expect(r.dead).toMatchObject({ why: m.m_firc_why_tcp_timeout(), dot: 'error' });
		expect(r.dead.state).toBe(m.m_proxy_node_down_for({ time: '7 минут' }));
		expect(r.skip).toMatchObject({ why: m.m_firc_skip_other(), whyMore: 'no …' });
	});

	// Мутации: старую проверку по просьбе держать после новой своей; ответивший остаётся «не отвечает».
	it('prefers a fresher probe until the tunnel checks the node itself', () => {
		const probe = { key: 'dead', ok: true, handshakeMs: 10, firstByteMs: 20, why: '', after: 100 };
		expect(rows({ dead: probe }).dead).toMatchObject({ ms: 30, state: m.m_proxy_node_reserve(), why: undefined });
		expect(rows({ dead: { ...probe, after: 50 } }).dead.ms).toBeUndefined();
		const failed = { ...probe, ok: false, why: 'refused', handshakeMs: null, firstByteMs: null };
		expect(rows({ 'NL-1': { ...failed, key: 'NL-1' } })['NL-1'].why).toBe('refused');
	});

	// Мутация: узлы стоящего туннеля потерять.
	it('shows the preview while the tunnel is not running', () => {
		const preview = [
			{ key: 'a', name: 'DE', speed: { down: 5, up: 1 } },
			{ key: 'b', name: 'FR', excluded: true },
		];
		const [a, b] = rowsOf(tunnel('t'), { live: undefined, preview, probes: {} }, 0);
		expect(a).toMatchObject({ key: 'a', mbps: 5, state: m.m_proxy_node_reserve() });
		expect(b.state).toBe(m.m_proxy_node_reserve());
		expect(excludeOf(t, 'b', false)).toEqual({ exclude: ['off', 'b'] });
		expect(excludeOf(t, 'off', true)).toEqual({ exclude: [] });
	});
});

describe('источники', () => {
	// Мутации: показать адрес подписки или ссылку; не пометить расход; дать «обновить» несохранённой.
	it('shows the host only, the usage and the fetch failure', () => {
		const state = live('t', {
			subscriptions: [{ name: 'S', nodes: 3, lastOk: 100, error: 'http://h/s 403', usage: { used: 9, total: 10, expire: 0 } }],
			nodes: [node('NL', 'active', { key: 'l:NL' })],
		});
		const rows = sourceRows(
			[
				{ id: 's', kind: 'subscription', name: 'S', url: 'https://u:p@sub.example/path?t=1' },
				{ id: 'l', kind: 'link', link: 'vless://secret@h:1' },
				{ kind: 'link', link: 'tt://SECRET' },
				{ kind: 'subscription', name: 'N', url: 'https://new.example/k' },
			],
			state,
			200_000,
			'ru',
		);
		expect(rows.map((r) => r.title)).toEqual(['sub.example', 'NL', 'TrustTunnel', 'new.example']);
		expect(JSON.stringify(rows)).not.toMatch(/secret|path|u:p/i);
		expect(rows[0]).toMatchObject({ bad: m.m_proxy_sub_error({ why: '… 403' }), refreshable: true, usage: { tone: 'warn', share: 0.9 } });
		expect(rows[3]).toMatchObject({ note: m.m_proxy_sub_unsaved(), refreshable: false });
	});

	// Мутации: принять чужое имя, повтор, адрес без схемы.
	it('refuses what fircd would not take, without echoing it', () => {
		const sub = { kind: 'subscription' as const, name: 'A', url: 'https://h/k' };
		expect(sourceProblem(sub, [])).toBeNull();
		expect(sourceProblem({ ...sub, url: 'h/k' }, [])).toBe(m.m_firc_proxy_bad_url());
		expect(sourceProblem({ ...sub, name: 'Подписка' }, [])).toBe(m.m_firc_source_bad_name());
		expect(sourceProblem(sub, [sub])).toBe(m.m_firc_source_taken_name());
		expect(sourceProblem({ kind: 'link', link: 'http://x' }, [])).toBe(m.m_firc_proxy_bad_link());
	});

	it('marks a spent or ending subscription', () => {
		const tone = (used: number, total: number, expire: number) => usageOf({ used, total, expire }, 1000, 'ru')?.tone;
		expect(tone(1, 10, 0)).toBeUndefined();
		expect(tone(10, 10, 0)).toBe('bad');
		expect(tone(1, 0, 999)).toBe('bad');
		expect(tone(1, 0, 1000 + 86400)).toBe('warn');
		expect(tone(1, 0, 1000 + 30 * 86400)).toBeUndefined();
	});

	// Мутации: потерять пустое значение (убирает штатный); принять строку без двоеточия.
	it('reads request headers line by line', () => {
		expect(headersOf('User-Agent: a:b\n\nX-A:')).toEqual({ 'User-Agent': 'a:b', 'X-A': '' });
		expect(headersOf('nonsense')).toBeNull();
		expect(headersOf('bad name: 1')).toBeNull();
		expect(headersText({ a: '1', b: '' })).toBe('a: 1\nb: ');
	});
});

describe('как выбирать и куда идти', () => {
	const t = tunnel('t', { select: 'latency', bandwidth: { url: 'u', strategy: 'qualify' }, advanced: { timeout: 5 } });

	// Мутации: оставить проверку скорости при порядке; не перевести порядок на задержку при её включении.
	it('moves the dependent fields together', () => {
		expect(byOrder(t)).toMatchObject({ select: 'order', failback: true, bandwidth: undefined, advanced: { timeout: 8 } });
		expect(byLatency({ ...t, advanced: { timeout: 8 } })).toMatchObject({ failback: false, advanced: { timeout: 5 } });
		expect(setSlow(tunnel('a'), true)).toMatchObject({ select: 'latency', bandwidth: { strategy: 'qualify', minMbps: 50 } });
		expect(setSlow(t, false)).toEqual({ bandwidth: undefined });
		expect(setMinimum(t, 10).bandwidth).toMatchObject({ minMbps: 10, url: 'u' });
		expect(setMinimum(tunnel('a'), 10)).toEqual({});
	});

	// Мутации: спрашивать о перезапуске выключенного или безобидной правки.
	it('knows which edits restart a running tunnel', () => {
		expect(restarts(t, { active: 2 }, same)).toBe(true);
		expect(restarts(t, { active: undefined, description: 'x', inbounds: [] }, same)).toBe(false);
		expect(restarts({ ...t, enable: false }, { active: 2 }, same)).toBe(false);
	});

	// Мутации: дать выбрать себя или замыкающий круг; потерять выбранный, которого нет.
	it('never offers a loop as the way out', () => {
		const a = tunnel('a');
		const b = tunnel('b', { uplink: { kind: 'tunnel', ref: 'a' } });
		const c = tunnel('c');
		expect(loops([a, b, c], 'a', 'b')).toBe(true);
		const ctx = { interfaces: [{ id: 'nwg0', name: 'WAN' }, { id: 'blackhole' }], tunnels: [a, b, c], states: [], coreTunnels: [] };
		expect(uplinkOptions(a, [a, b, c], ctx).map((o) => o.value)).toEqual(['auto', 'iface:nwg0', 'tunnel:c']);
		const gone = { ...a, uplink: { kind: 'iface' as const, ref: 'x' } };
		expect(uplinkOptions(gone, [gone], ctx).at(-1)).toMatchObject({ value: 'iface:x', label: 'x' });
		expect(parseUplink(uplinkValue(gone.uplink))).toEqual(gone.uplink);
		expect(parseUplink('auto')).toEqual({ kind: 'auto' });
	});

	// Мутации: порядок ключей и пустое считать изменением.
	it('compares tunnel values as fircd writes them', () => {
		expect(same({ a: 1, b: undefined, c: [] }, { c: undefined, a: 1 })).toBe(true);
		expect(same({ a: 1 }, { a: 2 })).toBe(false);
		expect(same({ a: '', b: 'x' }, { b: 'x' })).toBe(true);
	});

	// Мутации: пустое поле писать пустым; терять соседние ключи группы; показывать поля без замера.
	it('turns the fine fields into tunnel changes', () => {
		const field = (key: string, group?: string) => TUNE_FIELDS.find((f) => f.key === key && f.group === group)!;
		const typed = {
			[tuneId(field('interval'))]: '30',
			[tuneId(field('silence'))]: '',
			[tuneId(field('checkUrls'))]: 'http://a  http://b',
			[tuneId(field('budgetMiB', 'bandwidth'))]: '10x',
			[tuneId(field('insecure', 'advanced'))]: true,
		};
		expect(tuned(t, typed)).toEqual({
			interval: 30,
			silence: undefined,
			checkUrls: ['http://a', 'http://b'],
			bandwidth: { url: 'u', strategy: 'qualify', budgetMiB: '10x' },
			advanced: { timeout: 5, insecure: true },
		});
		expect(tuneShown(t, field('timeout', 'advanced'))).toBe('5');
		expect(tuneShown(t, field('insecure', 'advanced'))).toBe(false);
		expect(field('url', 'bandwidth').when!(tunnel('a'))).toBe(false);
		expect(field('tolerance').when!(tunnel('a'))).toBe(false);
	});
});
