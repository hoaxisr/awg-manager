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

// AWG 3.1 over NativeWG runs through awg_proxy, whose 1.4.0 build adds header
// protection (HP_KEY) + random trailers (RT). Older proxies silently ignore
// those tokens, so gate the NativeWG awg3 editor on the loaded proxy version —
// the NativeWG analogue of supportsAwg3 for the kernel module.
export function supportsAwg31Proxy(awgProxyVersion: string | undefined): boolean {
	const ver = /^(\d+)\.(\d+)/.exec(awgProxyVersion ?? '');
	if (!ver) return false;
	const major = Number(ver[1]);
	const minor = Number(ver[2]);
	return major > 1 || (major === 1 && minor >= 4);
}

// AWG 3.1 для NativeWG доступен, если его умеет либо загруженный awg_proxy,
// либо тот, что принесла сборка: модуль грузится лениво — под первый туннель,
// которому он нужен, — и до тех пор loaded пуст. Гейт только по loaded
// запирал бы фичу насмерть: ключ 3.1 негде ввести, пока нет модуля, а модуль
// не грузится, пока нет туннеля с ключом. Расхождение loaded и shipped
// объясняет отдельная плашка (см. awgProxyOutdated).
export function supportsAwg31OnNativeWG(
	loadedProxyVersion: string | undefined,
	shippedProxyVersion: string | undefined,
): boolean {
	return supportsAwg31Proxy(loadedProxyVersion) || supportsAwg31Proxy(shippedProxyVersion);
}

// The .ko shipped with the app is newer than the one currently in the kernel.
// awg_proxy is only reloaded when it has no live slots (rmmod would kill every
// running tunnel's proxy), so with a tunnel up the upgrade waits for a reboot —
// and until then AWG 3.1 stays unavailable with no visible reason.
export function awgProxyOutdated(
	loaded: string | undefined,
	expected: string | undefined,
): boolean {
	if (!loaded || !expected) return false;
	const parse = (v: string) => v.split('.').map(Number);
	const [a, b] = [parse(loaded), parse(expected)];
	for (let i = 0; i < Math.max(a.length, b.length); i++) {
		const l = a[i] ?? 0;
		const e = b[i] ?? 0;
		if (l !== e) return l < e;
	}
	return false;
}
