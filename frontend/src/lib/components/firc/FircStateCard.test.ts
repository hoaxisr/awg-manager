import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import FircStateCard from './FircStateCard.svelte';

describe('FircStateCard: отказ операции с пакетом', () => {
	afterEach(cleanup);

	it.each([
		['с кодом — текстом из словаря', 'UPDATE_NO_CHECKSUM', m.settings_update_no_checksum()],
		['без кода — как ответил сервер', undefined, 'opkg: сбой'],
	])('%s', (_, errorCode, text) => {
		render(FircStateCard, {
			props: {
				kind: 'unsupported',
				status: {
					state: 'unsupported',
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
		expect(screen.getByRole('alert')).toHaveTextContent(text);
	});
});
