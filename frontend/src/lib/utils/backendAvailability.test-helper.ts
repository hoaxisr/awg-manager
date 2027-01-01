import type { SystemInfo } from '$lib/api/tunnels';

/** Что умеет роутер: прошивка поднимает туннели сама, модуль ядра есть. */
export const sys = (nativewg: boolean, kernel: boolean) =>
	({ backends: { nativewg, kernel: { available: kernel } } }) as SystemInfo;
