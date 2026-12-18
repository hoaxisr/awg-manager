import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import RadioGroup from './RadioGroup.svelte';

const options = [
	{ value: 'a', label: 'Alpha' },
	{ value: 'b', label: 'Beta' },
	{ value: 'c', label: 'Gamma', disabled: true },
];

describe('RadioGroup', () => {
	afterEach(cleanup);

	it('marks the current value and reports the chosen one', async () => {
		const onchange = vi.fn();
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange });
		expect(screen.getByRole('radiogroup', { name: 'Pick' })).toBeTruthy();
		expect(screen.getByLabelText<HTMLInputElement>('Alpha').checked).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Beta').checked).toBe(false);
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>('Beta'));
		expect(onchange).toHaveBeenCalledWith('b');
	});

	it('disables single options or the whole group', () => {
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange: vi.fn() });
		expect(screen.getByLabelText<HTMLInputElement>('Gamma').disabled).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Beta').disabled).toBe(false);
		cleanup();
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, disabled: true, onchange: vi.fn() });
		expect(screen.getByLabelText<HTMLInputElement>('Beta').disabled).toBe(true);
	});
});
