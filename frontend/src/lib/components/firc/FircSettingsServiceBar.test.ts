import { afterEach, describe, expect, it } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import FircSettingsServiceBar from './FircSettingsServiceBar.svelte';
import { m } from '$lib/i18n';
import type { FircStatus } from '$lib/types/firc';

afterEach(cleanup);

const bar = (status: Partial<FircStatus>) =>
	render(FircSettingsServiceBar, {
		status: status as FircStatus,
		busyAction: null,
		pendingRestart: [],
		oncontrol: () => {},
	});

describe('FircSettingsServiceBar', () => {
	it('включён, но демон упал — «Стоп», а не «Запустить»', () => {
		bar({ selected: true, running: false });
		expect(screen.getByRole('button', { name: m.common_stop() })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.common_start() })).not.toBeInTheDocument();
	});

	it('выключен, но демон работает — есть и «Запустить», и «Стоп»', () => {
		bar({ selected: false, running: true });
		expect(screen.getByRole('button', { name: m.common_start() })).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.common_stop() })).toBeInTheDocument();
	});

	it('выключен — только «Запустить»', () => {
		bar({ selected: false, running: false });
		expect(screen.getByRole('button', { name: m.common_start() })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.common_stop() })).not.toBeInTheDocument();
	});
});
