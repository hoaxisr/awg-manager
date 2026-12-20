import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import RadioGroup from './RadioGroup.svelte';
import radioSource from './RadioGroup.svelte?raw';
import { phoneBlock, ruleFor } from '$lib/test-utils/cssRules';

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

	it('per-option help: own «?» after the option, outside its label', () => {
		render(RadioGroup, {
			label: 'Pick', name: 'pick', value: 'a', onchange: vi.fn(),
			options: [{ value: 'a', label: 'Alpha', help: 'About alpha' }, { value: 'b', label: 'Beta' }],
		});
		const hint = screen.getByRole('button', { name: (n) => n.includes('Alpha') });
		expect(hint.closest('label')).toBeNull();
		const alpha = screen.getByLabelText<HTMLInputElement>('Alpha');
		expect(document.getElementById(alpha.getAttribute('aria-describedby') ?? '')?.textContent).toBe('About alpha');
		expect(screen.getByLabelText('Beta').hasAttribute('aria-describedby')).toBe(false);
		expect(screen.queryByRole('button', { name: (n) => n.includes('Beta') })).toBeNull();
	});

	it('per-option help id does not carry the raw value (spaces would split describedby)', () => {
		render(RadioGroup, {
			label: 'Pick', name: 'pick', value: 'a b', onchange: vi.fn(),
			options: [{ value: 'a b', label: 'Alpha', help: 'About alpha' }],
		});
		const ref = screen.getByLabelText<HTMLInputElement>('Alpha').getAttribute('aria-describedby') ?? '';
		expect(ref).not.toMatch(/\s/);
		expect(document.getElementById(ref)?.textContent).toBe('About alpha');
	});

	it('names the group by its visible caption, not a duplicate aria-label', () => {
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange: vi.fn() });
		const group = screen.getByRole('radiogroup', { name: 'Pick' });
		expect(group.hasAttribute('aria-label')).toBe(false);
		const caption = document.getElementById(group.getAttribute('aria-labelledby') ?? '');
		expect(caption?.textContent).toBe('Pick');
		expect(group.contains(caption)).toBe(true);
	});

	it('disables single options or the whole group', () => {
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange: vi.fn() });
		expect(screen.getByLabelText<HTMLInputElement>('Gamma').disabled).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Beta').disabled).toBe(false);
		cleanup();
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, disabled: true, onchange: vi.fn() });
		expect(screen.getByLabelText<HTMLInputElement>('Beta').disabled).toBe(true);
	});

	it('in controlled mode keeps the mark on value until the parent changes it', async () => {
		const onchange = vi.fn();
		const view = render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, controlled: true, onchange });
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>('Beta'));
		expect(onchange).toHaveBeenCalledWith('b');
		expect(screen.getByLabelText<HTMLInputElement>('Alpha').checked).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Beta').checked).toBe(false);

		await view.rerender({ value: 'b' });
		expect(screen.getByLabelText<HTMLInputElement>('Beta').checked).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Alpha').checked).toBe(false);
	});

	it('on a phone puts the caption on its own line and the options one per line', () => {
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange: vi.fn() });
		const rule = ruleFor(phoneBlock(radioSource), '.radios', screen.getByRole('radiogroup'));
		expect(rule).toMatch(/flex-direction:\s*column/);
		expect(rule).toMatch(/align-items:\s*flex-start/);
		const opts = screen.getByLabelText('Alpha').closest('.radios-options');
		expect(ruleFor(phoneBlock(radioSource), '.radios-options', opts)).toMatch(/flex-direction:\s*column/);
	});

	it('options wrap as one block: in a narrow column they go under the caption, not one by one beside it', () => {
		render(RadioGroup, { label: 'Pick', name: 'pick', value: 'a', options, onchange: vi.fn() });
		const opts = screen.getByLabelText('Alpha').closest('.radios-options');
		expect(ruleFor(radioSource, '.radios-options', opts)).toMatch(/flex-wrap:\s*wrap/);
		for (const l of ['Beta', 'Gamma']) expect(screen.getByLabelText(l).closest('.radios-options')).toBe(opts);
		expect(opts!.contains(screen.getByText('Pick'))).toBe(false);
		expect(opts!.parentElement).toBe(screen.getByRole('radiogroup'));
	});
});
