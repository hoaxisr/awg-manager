// Создание сервера: подсказки и доступ.
import { getServer, editServer, createServer } from './api';
import { formOf, settingsOf } from './changes';
import type { NewServer, ServerNat, ServerOptions } from './types';

/** «10.20.0.0/24» из подсказки — адрес сервера в этой сети. */
export const hostOf = (subnet: string) => subnet.replace(/\.0\/(\d+)$/, '.1/$1');

export type Access = 'both' | 'internet' | 'home';

/** Домашняя сеть — `Bridge0`, иначе первый сегмент: гостевые сами не открываются. */
export const homeSegment = (options: ServerOptions | undefined) =>
	(options?.segments.find((s) => s.id === 'Bridge0') ?? options?.segments[0])?.id;

export function accessSettings(access: Access, home: string | undefined): { nat: ServerNat; lanSegments: string[] } {
	return {
		nat: access === 'home' ? 'none' : 'full',
		lanSegments: access !== 'internet' && home ? [home] : [],
	};
}

/**
 * Создать и выставить доступ. `POST` доступа не принимает, поэтому второе — обычной правкой; её отказ
 * сервер не отменяет и возвращается рядом с id.
 */
export async function create(server: NewServer, access: Access, home: string | undefined): Promise<{ id: string; failed?: unknown }> {
	const { id } = await createServer(server);
	const want = accessSettings(access, home);
	if (want.nat === 'full' && !want.lanSegments.length) return { id };
	try {
		const made = await getServer(id, false);
		await editServer(id, { ...settingsOf(formOf(made))!, ...want });
		return { id };
	} catch (failed) {
		return { id, failed };
	}
}
