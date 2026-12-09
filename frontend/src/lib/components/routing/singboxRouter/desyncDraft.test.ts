import { describe, expect, it } from 'vitest';
import type { SingboxRouterDesyncFields } from '$lib/types';
import { applyDesyncPreset, desync2Outbound, desyncDraftFrom, desyncFieldsFrom, desyncOutbound, desyncScanRows, shortStrategy } from './desyncDraft';

describe('desyncDraft', () => {
	it('new outbound defaults to preset auto only', () => {
		expect(desyncFieldsFrom(desyncDraftFrom())).toEqual({ preset: 'auto' });
	});

	it('round-trips fields, keeps explicit auto_tune false, drops empties', () => {
		const src = {
			preset: 'fake_split',
			fake_sni: 'example.org',
			fake_sni_pool: ['a.ru', 'b.ru'],
			ttl: 4,
			fooling: 'badseq',
			auto_tune: false,
			adaptive: { max_attempts: 3, ttl: '24h' },
			strategy: 'seqovl=1',
		};
		expect(desyncFieldsFrom(desyncDraftFrom(src))).toEqual(src);
	});

	it('round-trips extended TCP, fake and QUIC settings including explicit false and zero', () => {
		const src: SingboxRouterDesyncFields = {
			preset: 'auto', mode: 'hostfakesplit', split_pos: 'sni+1,endhost-1',
			tlsrec_pos: 'midsld', segment_order: '2,1,3', tlsrec_first: true,
			fake_placement: 'before_between', fake_delay: '0s', fake_tls_random: false,
			fake_tls_size: 0, fake_tls_template: 'compact', http_mod: 'hcsmix,rmspace',
			hostfake_mode: 'legacy', autottl: false,
			udp_mode: 'auto', quic_desync: false, quic_repeats: 0,
			adaptive: { max_buffer: 32768, network_id: 'wan-1' },
		};
		expect(desyncFieldsFrom(desyncDraftFrom(src))).toEqual(src);
	});

	it('preserves QUIC CRYPTO positions and order', () => {
		const src = { udp_mode: 'quic', quic_desync: true, quic_repeats: 2,
			quic_split_pos: 'sni+1,endhost-1', quic_order: 'reverse' };
		expect(desyncFieldsFrom(desyncDraftFrom(src))).toEqual(src);
	});

	it('can explicitly disable TLS record splitting inherited from strategy', () => {
		const src = { strategy: 'tlsrec_first=true', tlsrec_first: false };
		expect(desyncFieldsFrom(desyncDraftFrom(src))).toEqual(src);
	});

	it.each(['fake_tls_size', 'quic_repeats', 'max_buffer'] as const)('rejects non-integer %s', (field) => {
		const d = desyncDraftFrom();
		d[field] = '1.5';
		expect(() => desyncFieldsFrom(d)).toThrow(field);
	});

	it('rejects non-integer numbers', () => {
		const d = desyncDraftFrom();
		d.ttl = '3.5';
		expect(() => desyncFieldsFrom(d)).toThrow('ttl');
	});
});

describe('shortStrategy', () => {
	it('укорачивает хеш и не трогает прочее', () => {
		expect(shortStrategy('multi_split:0123456789abcdef0123456789abcdef')).toBe('multi_split·012345');
		expect(shortStrategy('split')).toBe('split');
	});
});

describe('applyDesyncPreset', () => {
	const udp = {
		udp_mode: 'quic', udp_ttl: 4, udp_repeats: 2, quic_desync: false,
		quic_repeats: 0, quic_split_pos: 'sni+1', quic_order: 'reverse',
	};

	// Цепочка профиля несовместима с TCP-полями формы, Adaptive и strategy.
	it('keeps only UDP and QUIC settings', () => {
		const draft = desyncDraftFrom({
			preset: 'auto', mode: 'fake_split', split_pos: 'midsld', fake_sni: 'a.ru', ttl: 4,
			repeats: 2, fooling: 'badseq', autottl: true, tlsrec_first: true, auto_tune: true,
			adaptive: { max_attempts: 3 }, strategy: 'seqovl=1', http_mod: 'hcsmix', ...udp,
		});
		const r = applyDesyncPreset(draft, { preset: 'zapret-7' });
		expect(desyncFieldsFrom(r.draft)).toEqual({ preset: 'zapret-7', ...udp });
		expect(r.strategyCleared).toBe(true);
	});

	it('keeps the mode of a scan row and reports nothing without strategy', () => {
		const r = applyDesyncPreset(desyncDraftFrom(), { preset: 'custom', mode: 'none' });
		expect(desyncFieldsFrom(r.draft)).toEqual({ preset: 'custom', mode: 'none' });
		expect(r.strategyCleared).toBe(false);
	});

	it('round-trips a saved zapret profile with UDP settings', () => {
		const src = { preset: 'zapret-7', udp_mode: 'quic', udp_ttl: 4 };
		expect(desyncFieldsFrom(desyncDraftFrom(src))).toEqual(src);
	});
});

describe('applyDesyncPreset: UDP, который примет ядро', () => {
	const apply = (src: Parameters<typeof desyncDraftFrom>[0]) =>
		desyncFieldsFrom(applyDesyncPreset(desyncDraftFrom(src), { preset: 'zapret-7' }).draft);

	// UDP/QUIC-ключи без своего udp_mode ядро отвергает при сохранении.
	it('drops UDP and QUIC keys that have no UDP mode', () => {
		expect(apply({ preset: 'auto', udp_ttl: 4, quic_desync: true, quic_split_pos: 'sni+1' }))
			.toEqual({ preset: 'zapret-7' });
		expect(apply({ preset: 'auto', udp_mode: 'none', udp_repeats: 2 }))
			.toEqual({ preset: 'zapret-7', udp_mode: 'none' });
	});

	it('drops only QUIC keys in stun mode', () => {
		expect(apply({ preset: 'auto', udp_mode: 'stun', udp_ttl: 4, quic_repeats: 2 }))
			.toEqual({ preset: 'zapret-7', udp_mode: 'stun', udp_ttl: 4 });
	});

	it('keeps the UDP desync a GT preset implied', () => {
		expect(apply({ preset: 'GT3', quic_split_pos: 'sni+1' })).toEqual({
			preset: 'zapret-7', udp_mode: 'auto', udp_repeats: 3,
			strategy: 'udp_out_range=1:3', quic_split_pos: 'sni+1',
		});
	});
});

describe('desyncOutbound', () => {
	// Полей привязки в форме нет — сохранение не должно их терять.
	it('keeps bind_interface and domain_resolver of the edited outbound', () => {
		const source = {
			type: 'desync' as const, tag: 'dpi', preset: 'split',
			bind_interface: 'nwg0', domain_resolver: { server: 'dns-direct' },
		};
		expect(desyncOutbound('dpi2', desyncDraftFrom(source), source)).toEqual({ ...source, tag: 'dpi2' });
		expect(desyncOutbound('new', desyncDraftFrom())).toEqual({ type: 'desync', tag: 'new', preset: 'auto' });
		expect(desyncOutbound('x', desyncDraftFrom(), { type: 'direct', tag: 'x', bind_interface: 'nwg0' }))
			.toEqual({ type: 'desync', tag: 'x', preset: 'auto' });
	});
});

describe('desyncScanRows', () => {
	const row = (label: string, successes: number) => ({
		label, preset: label, successes, attempts: successes || 1,
		result: { success: successes === 3, protocol: 'tls', target: 'a:443', latency_ms: 0, duration_ms: 0, bytes: 0 },
	});
	const scan = (set: string, running: boolean, rows: ReturnType<typeof row>[]) =>
		desyncScanRows({ set, running, rows }).map((r) => r.label);

	it('shows every base row and only working golden ones', () => {
		const rows = [row('none', 0), row('zapret-1', 0), row('zapret-2', 3)];
		expect(scan('base', false, rows)).toEqual(['none', 'zapret-1', 'zapret-2']);
		expect(scan('golden', false, rows)).toEqual(['none', 'zapret-2']);
	});

	// Иначе общая причина отказа (нет прав на raw-пакеты) не видна.
	it('shows the last failure when a finished golden scan found nothing', () => {
		const rows = [row('none', 0), row('zapret-1', 0), row('zapret-2', 0)];
		expect(scan('golden', false, rows)).toEqual(['none', 'zapret-2']);
		expect(scan('golden', true, rows)).toEqual(['none']);
	});
});

describe('desync2Outbound', () => {
	// Форма правит preset/auto_tune/adaptive; profiles, socket, привязку и
	// domain_resolver переносит из сохранённого как есть (решение 11).
	it('keeps profiles, socket, bind and resolver of the saved outbound', () => {
		const source = {
			type: 'desync2' as const,
			tag: 'dpi2',
			bind_interface: 'nwg0',
			domain_resolver: { server: 'dns-direct' },
			preset: 'split',
			auto_tune: false,
			adaptive: { max_attempts: 3, ttl: '24h' },
			profiles: [{ network: 'tcp', stages: [{ kind: 'tlsrec', pos: '6' }] }],
			socket: { wsize: 1 },
		};
		expect(desync2Outbound('dpi3', desyncDraftFrom(source), source)).toEqual({ ...source, tag: 'dpi3' });
	});

	it('writes only desync2 keys: v1 fields of the draft are dropped', () => {
		const d = { ...desyncDraftFrom(), preset: 'flowseal-general', ttl: '4', mode: 'split', strategy: 'seqovl=1', auto_tune: 'on' as const };
		expect(desync2Outbound('d', d)).toEqual({ type: 'desync2', tag: 'd', preset: 'flowseal-general', auto_tune: true });
	});

	it('does not carry profiles from a v1 source', () => {
		const v1 = { type: 'desync' as const, tag: 'd', preset: 'auto', bind_interface: 'nwg0' };
		expect(desync2Outbound('d', desyncDraftFrom(v1), v1)).toEqual({ type: 'desync2', tag: 'd', preset: 'auto' });
	});
});
