import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import FircStateCard from './FircStateCard.svelte';

describe('FircStateCard: отказ операции с пакетом', () => {
	afterEach(cleanup);

	const noChecksum = 'в списке пакетов репозитория нет контрольной суммы, пакет не скачан';
	it.each([
		['пакета нет, отказ с кодом', 'absent', 'UPDATE_NO_CHECKSUM', `Не удалось установить: ${noChecksum}`],
		['пакета нет, без кода — как ответил сервер', 'absent', undefined, 'Не удалось установить: opkg: сбой'],
		['старая версия, отказ с кодом', 'unsupported', 'UPDATE_NO_CHECKSUM', `Не удалось обновить: ${noChecksum}`],
		// Обновляли или удаляли — статус не говорит.
		['пакет стоит, без кода', 'ready', undefined, 'Не выполнено: opkg: сбой'],
		['пакет стоит, отказ с кодом', 'ready', 'UPDATE_NO_CHECKSUM', `Не удалось обновить: ${noChecksum}`],
		['старая версия, без кода', 'unsupported', undefined, 'Не выполнено: opkg: сбой'],
	] as const)('%s', (_, state, errorCode, text) => {
		render(FircStateCard, {
			props: {
				kind: state,
				status: {
					state,
					version: '1.3.0',
					minVersion: '1.4.0',
					selected: false,
					running: false,
					webUi: { enabled: false },
					op: { busy: false, busyAction: '', progress: 0, error: 'opkg: сбой', errorCode },
				},
				onaction: vi.fn(),
			},
		});
		expect(screen.getByRole('alert')).toHaveTextContent(new RegExp(`^${text}$`));
	});
});
