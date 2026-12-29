// Подробный состав способа словами, по приёму за приёмом (как писал веб-интерфейс firc 2.x).
import { m } from '$lib/i18n';
import type { StrategyPart } from './desyncTypes';

/** Метка места разреза (`pos` zapret2) словами; незнакомая остаётся как есть. */
function placeOf(marker: string): string {
	if (/^\d+$/.test(marker)) return Number(marker) <= 8 ? m.m_firc_cut_start() : m.m_firc_cut_byte({ n: marker });
	if (/^-\d+$/.test(marker)) return m.m_firc_cut_end();
	if (/^(host|sni)([+-]0|-\d+)?$/.test(marker) || /^sniext([+-]\d+)?$/.test(marker)) return m.m_firc_cut_before_name();
	if (/^endhost(-0|\+\d+)?$/.test(marker)) return m.m_firc_cut_after_name();
	if (/^(host|sni|endhost|sld|midsld|endsld)([+-]\d+)?$/.test(marker)) return m.m_firc_cut_in_name();
	return marker;
}

function placesOf(list: string): string {
	if (list === 'sni+1') return m.m_firc_cut_first_letter();
	if (list === 'sni+1,endhost-1') return m.m_firc_cut_both_letters();
	const places = [...new Set((list || '2').split(',').map((p) => placeOf(p.trim())))];
	const last = places.pop()!;
	return places.length ? m.m_firc_cut_and({ places: places.join(', '), last }) : last;
}

function noiseOf(arg: string): string {
	const [count, first] = arg.split(',').map(Number);
	return first === 1 ? m.m_firc_step_noise_first({ count }) : m.m_firc_step_noise_each({ count, first });
}

const WHERE: Record<string, (i: { where: string }) => string> = {
	split: m.m_firc_step_split,
	disorder: m.m_firc_step_disorder,
	fakedsplit: m.m_firc_step_fakedsplit,
	fakeddisorder: m.m_firc_step_fakeddisorder,
};

const PLAIN: Record<string, () => string> = {
	overlap: m.m_firc_step_overlap,
	reaches: m.m_firc_step_reaches,
	reverse: m.m_firc_step_reverse,
	hostlast: m.m_firc_step_hostlast,
	syndata: m.m_firc_step_syndata,
	syncopy: m.m_firc_step_syncopy,
	ackhide: m.m_firc_step_ackhide,
	window: m.m_firc_step_window,
	warm: m.m_firc_step_warm,
	urgent: m.m_firc_step_urgent,
};

function stepOf({ kind, arg = '' }: StrategyPart): string {
	if (Object.hasOwn(WHERE, kind)) return WHERE[kind]({ where: placesOf(arg) });
	if (Object.hasOwn(PLAIN, kind)) return PLAIN[kind]();
	switch (kind) {
		case 'fake':
			return arg ? m.m_firc_step_fake_of({ site: arg }) : m.m_firc_step_fake();
		case 'hostfake':
			return arg ? m.m_firc_step_hostfake_of({ site: arg }) : m.m_firc_step_hostfake();
		case 'noise':
			return noiseOf(arg);
		case 'times':
			return m.m_firc_step_times({ count: Number(arg) });
		case 'pad': {
			const bytes = Number(arg);
			return bytes < 0 ? m.m_firc_step_shorter({ count: -bytes }) : m.m_firc_step_longer({ count: bytes });
		}
		case 'frag':
			return m.m_firc_step_frag({ n: arg });
		case 'fragback':
			return m.m_firc_step_fragback({ n: arg });
		case 'raw':
			return arg;
		default:
			return arg ? `${kind} ${arg}` : kind;
	}
}

export const describe = (parts: StrategyPart[] | undefined): string => (parts ?? []).map(stepOf).join(', ');
