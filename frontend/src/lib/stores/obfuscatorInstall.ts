import { api } from '$lib/api/client';
import type { ObfuscatorInstallStatus, ObfuscatorSubsystem } from '$lib/types';
import { createPollingStore, type PollingStore } from './polling';
import { registerStore } from './storeRegistry';

/**
 * Статус установки бинарей обфускаторов — по одному store на подсистему.
 * Его читает карточка «Обфускаторы»: версия, наличие обновления и число
 * туннелей, по которому удаление бинаря заперто.
 *
 * Подписан на `obfuscator.binaries` (установка/удаление в другой вкладке) и на
 * `tunnels`: создание и удаление туннеля меняет счётчик, а без инвалидации
 * кнопка «Удалить» осталась бы в прежнем состоянии до перезагрузки страницы.
 */
function storeFor(subsystem: ObfuscatorSubsystem): PollingStore<ObfuscatorInstallStatus> {
	const store = createPollingStore<ObfuscatorInstallStatus>(
		() => api.obfuscatorInstallStatus(subsystem),
		// Сами бинари меняются только нашими же действиями, поэтому опрос редкий.
		{ staleTime: 60_000, pollInterval: 60_000 },
	);
	registerStore('obfuscator.binaries', store);
	registerStore('tunnels', store);
	return store;
}

export const obfuscatorInstallStatus: Record<ObfuscatorSubsystem, PollingStore<ObfuscatorInstallStatus>> = {
	'obf-phobos': storeFor('obf-phobos'),
	'obf-clusterm': storeFor('obf-clusterm'),
};
