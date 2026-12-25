import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import SkipServersEditor from './SkipServersEditor.svelte';

function show(over = {}) {
	const on = { onsave: vi.fn(), onclose: vi.fn() };
	return { ...on, ...render(SkipServersEditor, { props: { open: true, codes: ['DME', 'LED'], locale: 'ru', saving: false, ...on, ...over } }) };
}
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const type = (value: string) => fireEvent.input(screen.getByRole('textbox'), { target: { value } });
const listed = () => screen.queryAllByRole('listitem').map((li) => li.textContent?.trim());

afterEach(cleanup);

describe('SkipServersEditor', () => {
	it('skip editor saves the edited list and keeps the draft across reloads', async () => {
		const { onsave, rerender } = show();
		expect(listed()).toEqual(['Москва (DME)', 'Петербург (LED)']);
		await press('Больше не пропускать: Москва (DME)');
		await press('+ Екатеринбург (SVX)');
		await type('hel');
		await rerender({ codes: ['KJA'] });
		expect(listed()).toEqual(['Петербург (LED)', 'Екатеринбург (SVX)']);
		await press(m.common_add());
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[['LED', 'SVX', 'HEL']]]);
	});

	it('footer starts with saving', () => {
		show();
		const footer = [...document.querySelectorAll('.kv-actions .btn')].map((b) => b.textContent?.trim());
		expect(footer).toEqual([m.common_save(), m.common_cancel()]);
	});

	it('takes the list anew every time it opens', async () => {
		const { rerender } = show();
		await press('+ Красноярск (KJA)');
		await rerender({ open: false });
		await rerender({ open: true, codes: ['OVB'] });
		expect(listed()).toEqual(['Новосибирск (OVB)']);
	});

	it('quick additions leave out what is listed', () => {
		show();
		expect(screen.getAllByRole('button').map((b) => b.textContent?.trim()).filter((t) => t?.startsWith('+'))).toEqual([
			'+ Красноярск (KJA)',
			'+ Новосибирск (OVB)',
			'+ Екатеринбург (SVX)',
		]);
	});

	it('skip editor saves an empty list as empty', async () => {
		const { onsave } = show({ codes: ['DME'] });
		await press('Больше не пропускать: Москва (DME)');
		expect(screen.getByRole('dialog').textContent).toContain('Не пропускаем ни одного');
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[[]]]);
	});

	it('skip editor rejects a malformed code before saving', async () => {
		const { onsave } = show();
		for (const bad of ['HE', 'HELS', 'Х1Х']) {
			await type(bad);
			await press(m.common_save());
			expect(screen.getByText(m.m_freevpn_skip_code_invalid())).toBeTruthy();
		}
		expect(onsave).not.toHaveBeenCalled();
		// Код, который забыли добавить кнопкой, сохраняется вместе со списком.
		await type(' fra ');
		expect(screen.queryByText(m.m_freevpn_skip_code_invalid())).toBeNull();
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[['DME', 'LED', 'FRA']]]);
	});

	it('asks before throwing the changes away', async () => {
		const { onclose } = show();
		await press('+ Красноярск (KJA)');
		await press(m.common_cancel());
		expect(onclose).not.toHaveBeenCalled();
		await press(m.routing_page_stay());
		expect(listed()).toContain('Красноярск (KJA)');
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		await press(m.editor_discard_confirm());
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('closes at once when nothing has changed, but not while saving', async () => {
		const { onclose, rerender } = show();
		await rerender({ saving: true });
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
		await rerender({ saving: false });
		await press(m.common_cancel());
		expect(onclose).toHaveBeenCalledTimes(1);
	});
});
