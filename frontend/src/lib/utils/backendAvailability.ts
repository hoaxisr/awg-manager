import { m } from '$lib/i18n';
import type { Backend, SystemInfo } from '$lib/api/tunnels';

export type TunnelBackend = Backend;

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
 * иначе через модуль ядра. Ядро вид само не выбирает, поэтому без сведений о
 * системе — средствами Keenetic: оно откажет с причиной.
 */
export function autoBackend(info: SystemInfo | null | undefined): TunnelBackend {
	return info && !info.backends.nativewg && info.backends.kernel.available ? 'kernel' : 'nativewg';
}

/** Почему вид недоступен — словами; пустая строка — доступен или данных ещё нет. */
export function backendUnavailable(backend: TunnelBackend, info: SystemInfo | null | undefined): string {
	if (!info) return '';
	if (backend === 'nativewg') return info.backends.nativewg ? '' : m.backend_nativewg_unavailable();
	return info.backends.kernel.available ? '' : m.backend_kernel_no_module();
}

// AWG 3.0 device params are only honoured by the 3.x AmneziaWG kernel module.
// Older modules ignore the netlink attributes without an error, so the tunnel
// would look configured while running plain AWG 2.0 — gate the editor instead.
export function supportsAwg3(kernelModuleLoadedVersion: string | undefined): boolean {
	return /^3\./.test(kernelModuleLoadedVersion ?? '');
}
