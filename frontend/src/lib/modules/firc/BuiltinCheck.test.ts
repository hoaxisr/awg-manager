import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { describe, expect, it, vi } from 'vitest';
import { screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { click, h, open, openWays, server, type } from './desyncPage.test-helper';
import { checkRes } from './fixtures.test-helper';
import { wayName } from './strategyWords';

const golden = () => screen.getByRole('button', { name: m.m_firc_own_check_named({ name: wayName('golden:1') }) });
const quic = () => screen.getByRole('button', { name: m.m_firc_own_check_named({ name: wayName('quic:1') }) });
const dialog = () => screen.getByRole('dialog');
const checkGolden = () => click(m.m_firc_own_check_named({ name: wayName('golden:1') }));

const sites = [{ host: 'a.com', tcp: { state: 'closed' as const, opened: 0, tried: 3 } }];
const cells = [{ state: 'end' as const, opened: 3, tried: 3 }];
const done = (id: number, way?: string) => checkRes({ id, state: 'done', sites, rows: [{ n: 1, id: way, proto: 'tcp', cells }] });

const reread = async (ready: () => void) => {
	invalidateResource('firc.data', 'strategies');
	await vi.waitFor(ready);
};

async function builtin() {
	const data = server();
	await open();
	await openWays(m.m_firc_ways_builtin);
	await type(m.m_firc_sites(), 'a.com');
	return data;
}

describe('проверка встроенного способа', () => {
	// Мутации: не тот id или без туннеля; таблица не под своей строкой; итог не переживает закрытия окна.
	it('sends the id and keeps the result under its row', async () => {
		const data = await builtin();
		data['/strategy-check'] = done(7, 'golden:1');
		await checkGolden();
		expect(h.post).toHaveBeenCalledWith('/strategy-check', { tunnel: 'd', sites: ['a.com'], builtin: ['golden:1'] });

		const placed = () => {
			const table = screen.getByRole('table');
			expect(table).toHaveTextContent(wayName('golden:1'));
			expect(table).toHaveTextContent(m.m_firc_cell_opened({ opened: 3, tried: 3 }));
			expect(golden().compareDocumentPosition(table)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
			expect(quic().compareDocumentPosition(table)).toBe(Node.DOCUMENT_POSITION_PRECEDING);
		};
		placed();
		await click(m.common_close());
		await openWays(m.m_firc_ways_builtin);
		placed();
		expect(screen.getByLabelText(m.m_firc_sites())).toHaveValue('a.com');
	});

	// Мутации: не гасить при чужой проверке или подборе; не гасить при негодных сайтах.
	it('is unavailable while anything runs or the sites are bad', async () => {
		const data = await builtin();
		expect(golden()).toBeEnabled();
		await type(m.m_firc_sites(), 'nonsense');
		expect(golden()).toBeDisabled();
		await type(m.m_firc_sites(), 'a.com');
		data['/strategy-check'] = checkRes({ id: 5, mode: 'find' });
		await reread(() => expect(golden()).toBeDisabled());
		expect(quic()).toBeDisabled();
		expect(dialog()).toHaveTextContent(m.m_firc_run_other());
	});

	// Мутации: показывать строки своего способа или чужой вкладки под встроенным.
	it('does not show a check of another window or tab', async () => {
		const data = await builtin();
		data['/strategy-check'] = done(7, 'golden:1');
		await checkGolden();
		// Чужая следующая — с тем же способом.
		data['/strategy-check'] = done(8, 'golden:1');
		await reread(() => expect(screen.queryByRole('table')).toBeNull());
		data['/strategy-check'] = done(7, 'golden:1');
		await reread(() => expect(screen.queryByRole('table')).not.toBeNull());
		// Другая вкладка, тот же номер после перезапуска `fircd`.
		data['/strategy-check'] = done(7, 'quic:1');
		await reread(() => expect(screen.queryByRole('table')).toBeNull());
	});

	// Мутация: принимать ход встроенной проверки за свой в окне вставки.
	it('is a stranger in the paste window', async () => {
		const data = await builtin();
		data['/strategy-check'] = checkRes({ id: 7, sites, done: 1, total: 3, rows: [{ n: 1, id: 'golden:1', proto: 'tcp', cells }] });
		await checkGolden();
		expect(dialog()).toHaveTextContent(m.m_firc_run_progress({ done: 1, total: 3 }));
		await click(m.common_close());
		await click(m.m_firc_add_open());
		expect(dialog()).toHaveTextContent(m.m_firc_run_other());
		expect(screen.queryByRole('table')).toBeNull();
	});

	// Мутации: общая ошибка вместо версии; версия на любой отказ.
	it('says that an old fircd cannot check a built-in way', async () => {
		await builtin();
		h.post.mockRejectedValue(new ApiError('firc.daemon', 'bad pick', 400, { code: 'value', arg: 'pick' }));
		await checkGolden();
		expect(dialog()).toHaveTextContent(m.m_firc_check_old());
		h.post.mockRejectedValue(new ApiError('firc.daemon', 'bad sites', 400, { code: 'value', arg: 'sites' }));
		await checkGolden();
		expect(dialog()).not.toHaveTextContent(m.m_firc_check_old());
	});
});
