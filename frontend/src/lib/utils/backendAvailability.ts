import { m } from '$lib/i18n';
import type { SystemInfo } from '$lib/types';

export type TunnelBackend = 'nativewg' | 'kernel';

/** Название вида туннеля; одно на всю панель. */
export function backendLabel(backend: string | undefined): string {
	switch (backend) {
		case 'nativewg':
			return m.backend_name_nativewg();
		case 'kernel':
			return m.backend_name_kernel();
		default:
			return '';
	}
}

/**
 * Вид, который панель выбирает сама: средствами Keenetic, если прошивка умеет,
 * иначе через модуль ядра. Без данных о системе — средствами Keenetic: сервер
 * откажет с причиной, а не заведёт туннель молча другим видом.
 */
export function autoBackend(info: SystemInfo | null | undefined): TunnelBackend {
	const avail = info?.backendAvailability;
	return avail && !avail.nativewg && avail.kernel ? 'kernel' : 'nativewg';
}

/** Почему вид недоступен — словами; пустая строка — доступен или данных ещё нет. */
export function backendUnavailable(backend: TunnelBackend, info: SystemInfo | null | undefined): string {
	const avail = info?.backendAvailability;
	if (!info || !avail || avail[backend]) return '';
	if (backend === 'nativewg') {
		if (info.nativewgReason === 'no-component') return m.backend_no_wg_component();
		if (info.nativewgReason === 'no-obfuscation') return m.backend_no_obfuscation();
		return m.backend_nativewg_unavailable();
	}
	return info.kernelModuleExists ? m.backend_kernel_not_loaded() : m.backend_kernel_no_module();
}

// AWG 3.0 device params are only honoured by the 3.x AmneziaWG kernel module.
// Older modules ignore the netlink attributes without an error, so the tunnel
// would look configured while running plain AWG 2.0 — gate the editor instead.
export function supportsAwg3(kernelModuleLoadedVersion: string | undefined): boolean {
	return /^3\./.test(kernelModuleLoadedVersion ?? '');
}
