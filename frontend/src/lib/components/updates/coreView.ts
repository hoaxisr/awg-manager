// Что показать в строке «Обновление».
import type { CoreOperation, CoreUpdate } from '$lib/api/coreUpdate';
import { m } from '$lib/i18n';
import { mib } from './view';

export type UpdateState = 'available' | 'none' | 'checking' | 'failed' | 'absent' | 'unknown';

export interface UpdateRow {
	state: UpdateState;
	badge?: { tone: 'ok' | 'off' | 'warn' | 'err'; text: string };
	text: string;
	/** «Что нового»: есть не у всякой версии. */
	link?: string;
}

export interface UpdateFormat {
	size: (bytes: number) => string;
	/** Когда проверяли, словами. */
	ago: (sec: number) => string;
}

/** Выпуск на GitHub: тег пишет `-` там, где у opkg `~`. У сборки с `+` выпуска нет. */
export function releaseUrl(version: string): string | null {
	if (version.includes('+')) return null;
	return `https://github.com/hoaxisr/awg-manager/releases/tag/v${version.replaceAll('~', '-')}`;
}

export function updateRow(u: CoreUpdate, fmt: UpdateFormat): UpdateRow {
	if (u.checking) return { state: 'checking', text: m.update_checking() };
	if (u.checkError)
		return {
			state: 'failed',
			badge: { tone: 'err', text: m.update_failed() },
			text: u.checkError.message,
		};
	if (u.latest)
		return {
			state: 'available',
			badge: { tone: 'warn', text: m.update_available() },
			text: `${u.latest.version} · ${fmt.size(u.latest.size)}`,
			link: releaseUrl(u.latest.version) ?? undefined,
		};
	if (u.absent) return { state: 'absent', text: m.update_absent() };
	if (u.checkedAt === undefined) return { state: 'unknown', text: '—' };
	return {
		state: 'none',
		badge: { tone: 'ok', text: m.update_none() },
		text: m.update_checked({ ago: fmt.ago(u.checkedAt) }),
	};
}

export function progressLine({ version, step, done, total }: CoreOperation): string {
	if (step === 'verify') return m.update_verifying({ version });
	if (step === 'install') return m.update_installing({ version });
	// Размера ещё нет — только что качается.
	if (total === 0) return m.update_downloading({ version });
	return m.update_downloading_sized({ version, done: mib(done), total: mib(total) });
}
