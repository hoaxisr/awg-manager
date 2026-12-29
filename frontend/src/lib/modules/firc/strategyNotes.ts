// Оговорки разбора вставленного способа и то, почему его нельзя сохранить.
import { m } from '$lib/i18n';
import type { Found, StrategyNote } from './desyncTypes';
import { refusedWay } from './strategyReasons';
import { wayName } from './strategyWords';

const NOTES: Record<string, (v: { arg: string }) => string> = {
	every_name: m.m_firc_note_every_name,
	any_port: m.m_firc_note_any_port,
	auto: m.m_firc_note_auto,
	split_numbers: m.m_firc_note_split_numbers,
	other_packets: m.m_firc_note_other_packets,
	never_runs: m.m_firc_note_never_runs,
	first_only: m.m_firc_note_first_only,
	skip_payload: m.m_firc_note_skip_payload,
	skip_range: m.m_firc_note_skip_range,
	skip_blob: m.m_firc_note_skip_blob,
	zero_blob: m.m_firc_note_zero_blob,
	init_ignored: m.m_firc_note_init_ignored,
	one_marker: m.m_firc_note_one_marker,
	no_effect: m.m_firc_note_no_effect,
	ignored: m.m_firc_note_ignored,
	rest_ignored: m.m_firc_note_rest_ignored,
	section_skipped: m.m_firc_note_section_skipped,
	syn: m.m_firc_note_syn,
	badsum: m.m_firc_note_badsum,
	ttl: m.m_firc_note_ttl,
	full_ttl: m.m_firc_note_full_ttl,
	more: m.m_firc_note_more,
};

export const noteText = ({ code, arg = '' }: StrategyNote) => NOTES[code]?.({ arg }) ?? `${code} ${arg}`.trim();

/** `text` пуст — сохранить можно. */
export function whyNot(f: Found): { text: string; raw: string | null } {
	const say = (text: string) => ({ text, raw: null });
	if (f.state === 'ok') return say('');
	if (f.state === 'file') return say(m.m_firc_found_file({ name: f.arg ?? '' }));
	const same = f.state === 'known' ? f.same : f.code === 'same' ? f.arg : undefined;
	if (same === undefined) return refusedWay(f);
	if (/^\d+$/.test(same)) return say(m.m_firc_found_repeat({ n: same }));
	// Известный отмечается для проверки на сайтах, но в «Добавить выбранные» не входит.
	const known = f.state === 'known' ? m.m_firc_found_known_skip : m.m_firc_found_known;
	return say(known({ name: wayName(same) }));
}

/** Что проверить на сайтах можно: сохраняемое и уже известное. */
export const playable = (f: Found) => f.state === 'ok' || f.state === 'known';
