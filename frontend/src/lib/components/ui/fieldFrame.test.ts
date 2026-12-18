import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import Input from './Input.svelte';
import Dropdown from './Dropdown.svelte';
import inputSource from './Input.svelte?raw';
import dropdownSource from './Dropdown.svelte?raw';
import chipSource from './ChipMultiSelect.svelte?raw';

/** Тело первого правила `selector { … }` из <style> исходника. */
function ruleBody(source: string, selector: string): string {
	const style = source.slice(source.indexOf('<style>'));
	const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
	const body = new RegExp(`(?:^|[\\s,}])${esc}\\s*\\{([^}]*)\\}`).exec(style)?.[1];
	if (body === undefined) throw new Error(`no rule ${selector}`);
	return body;
}

// Поле как у роутера: белое, рамка 1px токеном границы, радиус 3px, высота 40px.
function expectRouterFrame(body: string, heightProp = 'height'): void {
	expect(body).toMatch(new RegExp(`(^|[\\s;])${heightProp}:\\s*40px`));
	expect(body).toMatch(/border-radius:\s*3px/);
	expect(body).toMatch(/border:\s*1px solid var\(--ndwu-color-gray-20\)/);
	expect(body).toMatch(/background:\s*var\(--ndwu-color-gray-0\)/);
}

describe('router-style field frame', () => {
	afterEach(cleanup);

	it('Input: 40px frame, label on the top border', () => {
		expectRouterFrame(ruleBody(inputSource, '.input-control'));
		const { container } = render(Input, { label: 'Адрес', id: 'a' });
		const caption = screen.getByText('Адрес');
		expect(caption.closest('.control')).toBe(container.querySelector('.control'));
		expect(ruleBody(inputSource, '.field-label')).toMatch(/position:\s*absolute/);
	});

	it('Dropdown: same frame as Input, label on the top border', () => {
		expectRouterFrame(ruleBody(dropdownSource, '.trigger'));
		expect(ruleBody(dropdownSource, '.trigger.open')).toMatch(/var\(--ndwu-color-brand-50\)/);
		expect(ruleBody(dropdownSource, '.has-error .trigger')).toMatch(/var\(--ndwu-color-red-40\)/);
		const { container } = render(Dropdown, { label: 'Маршрут', options: [{ value: 'a', label: 'A' }] });
		const caption = container.querySelector('label.field-caption');
		expect(caption?.textContent).toBe('Маршрут');
		expect(caption?.closest('.control')).not.toBeNull();
		expect(ruleBody(dropdownSource, '.field-label')).toMatch(/position:\s*absolute/);
		// Подпись по-прежнему называет поле.
		expect(screen.getByLabelText<HTMLButtonElement>('Маршрут').tagName).toBe('BUTTON');
	});

	it('Dropdown without a label is a plain framed field', () => {
		const { container } = render(Dropdown, { options: [{ value: 'a', label: 'A' }] });
		expect(container.querySelector('.field-label')).toBeNull();
		expect(container.querySelector('.trigger')).not.toBeNull();
	});

	it('ChipMultiSelect: chips sit in the same frame', () => {
		expectRouterFrame(ruleBody(chipSource, '.chips'), 'min-height');
	});
});
