// Что сказать о списке под его названием.
import { m } from '$lib/i18n';
import type { CoreTunnel, Model, RuleSet, ShoesState } from './api';
import { tooOften, type Draft } from './model';
import { listStatus, tunnelName, tunnelUse } from './view';
import { intervalText, useNote } from './words';

/** `bad` — то, что надо исправить, `sr-only` — то, что видно по точке. */
export type ListNote = { text: string; tone?: 'bad' | 'warned' | 'sr-only' };

export function listNotes(set: RuleSet, base: Model, draft: Draft, s: ShoesState | null, tunnels: CoreTunnel[] | null): ListNote[] {
	const through = () => {
		if (set.via === null) return '';
		const text = m.m_shoes_list_through({ name: tunnelName(set.via, tunnels) });
		const note = useNote(tunnelUse(set.via, s, tunnels), set.via);
		return note ? `${text}, ${note}` : text;
	};
	const status = listStatus(set, base, draft, s);
	// Без адресов — список сайтов.
	const ranges = status === 'loaded' ? (s?.ruleLists.find((l) => l.tag === set.tag)?.ranges ?? 0) : 0;
	return [
		{ text: [intervalText(set.updateInterval), through()].filter(Boolean).join(', ') },
		...(status === 'loaded' ? [{ text: m.m_shoes_list_loaded(), tone: 'sr-only' as const }] : []),
		...(ranges > 0 ? [{ text: m.m_shoes_count_nets({ count: ranges }) }] : []),
		...(status === 'unused' ? [{ text: m.m_shoes_list_unused() }] : []),
		...(status === 'failed' ? [{ text: m.m_shoes_list_failed(), tone: 'bad' as const }] : []),
		...(s?.listsOverLimit.some((l) => l.tag === set.tag) ? [{ text: m.m_shoes_list_too_big(), tone: 'warned' as const }] : []),
		...(draft.model.ruleCacheDir !== null && tooOften(set.updateInterval) ? [{ text: m.m_shoes_field_interval(), tone: 'bad' as const }] : []),
	];
}
