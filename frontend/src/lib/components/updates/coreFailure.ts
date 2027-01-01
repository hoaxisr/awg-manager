// Почему новая версия не установилась — словами. Отказ приходит ответом на нажатие или итогом `lastResult`.
import type { CoreResult } from '$lib/api/coreUpdate';
import { m } from '$lib/i18n';
import { capitalize, formatBytes } from '$lib/utils/format';
import { explain } from './view';

/** `need` и `have` есть только у отказа на нажатие: в итоге установки чисел нет. */
export type CoreFailed = Pick<CoreResult, 'version' | 'stage' | 'code' | 'message' | 'hint' | 'opkgCode' | 'errors'> & {
	need?: number;
	have?: number;
};

export interface CoreFailureView {
	title: string;
	body: string;
	/** Причина словами ядра и `opkg` — под раскрытием. */
	technical: string;
}

/** Те же слова, что у компонентов. */
const SHARED = ['hash_mismatch', 'unavailable'];

/** `incomplete` — установка прошла наполовину, и обещать прежнюю версию нельзя. */
export function coreFailure(f: CoreFailed, incomplete: boolean): CoreFailureView {
	const kept = incomplete ? '' : m.update_fail_kept();
	const view = (title: string, ...body: string[]): CoreFailureView => ({
		title,
		body: body.filter(Boolean).join(' '),
		technical: [f.message, ...(f.errors ?? []), f.opkgCode === undefined ? '' : m.update_fail_opkg_code({ code: f.opkgCode })]
			.filter(Boolean)
			.join('\n'),
	});

	if (f.code === 'no_space' || f.hint === 'space') {
		// Посреди установки повтор сам не поможет — сначала место.
		if (f.stage === 'install') return view(m.update_fail_space_install(), m.update_fail_space_free(), kept);
		if (f.need === undefined || f.have === undefined) return view(m.update_fail_space(), m.update_fail_space_free(), kept);
		const numbers = m.components_fail_no_space_numbers({ need: formatBytes(f.need, 1), have: formatBytes(f.have, 1) });
		// Числа сказали всё: раскрывать нечего.
		return { ...view(m.update_fail_space(), numbers, kept), technical: '' };
	}
	if (f.hint === 'lock') return view(m.update_fail_lock(), m.update_fail_lock_hint(), kept);
	if (f.hint === 'dns') return view(m.update_fail_dns(), m.update_fail_dns_hint(), kept);
	if (f.code === 'download_failed') return view(m.update_fail_download(), m.components_fail_download_hint(), kept);
	if (f.code && SHARED.includes(f.code)) {
		const { text, hint } = explain({ code: f.code, message: f.message ?? '' }, (name) => name, 'own');
		return view(`${capitalize(text)}.`, hint, kept);
	}
	return view(m.update_fail_generic(), kept);
}
