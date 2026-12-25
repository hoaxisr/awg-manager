import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import SaveBar from './SaveBar.svelte';

const save = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() });
const cancel = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_cancel() });

function show(props: { dirty: boolean; saving?: boolean }) {
	const onsave = vi.fn();
	const oncancel = vi.fn();
	return { onsave, oncancel, ...render(SaveBar, { props: { ...props, onsave, oncancel } }) };
}

describe('SaveBar', () => {
	it('absent when clean', async () => {
		const { container, rerender } = show({ dirty: false });
		expect(container.querySelector('.save-bar')).toBeNull();
		expect(screen.queryAllByRole('button')).toEqual([]);
		await rerender({ dirty: true });
		expect(save()).toBeTruthy();
		await rerender({ dirty: false });
		expect(container.querySelector('.save-bar')).toBeNull();
	});

	it('save and cancel call back', async () => {
		const { onsave, oncancel } = show({ dirty: true });
		await fireEvent.click(save());
		expect(onsave).toHaveBeenCalledTimes(1);
		expect(oncancel).not.toHaveBeenCalled();
		await fireEvent.click(cancel());
		expect(oncancel).toHaveBeenCalledTimes(1);
		expect(onsave).toHaveBeenCalledTimes(1);
	});

	it('cancel disabled while saving', () => {
		show({ dirty: true, saving: true });
		expect(cancel().disabled).toBe(true);
		// Второе нажатие «Сохранить» не отправит второй запрос.
		expect(save().disabled).toBe(true);
		expect(save().getAttribute('aria-busy')).toBe('true');
	});
});
