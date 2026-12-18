import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import Input from './Input.svelte';
import Dropdown from './Dropdown.svelte';
import inputSource from './Input.svelte?raw';
import dropdownSource from './Dropdown.svelte?raw';
import chipSource from './ChipMultiSelect.svelte?raw';
import ChipCodesEditor from '../warpscout/ChipCodesEditor.svelte';
import codesSource from '../warpscout/ChipCodesEditor.svelte?raw';

// CSS-импорт vitest подменяет пустым модулем, поэтому app.css читается с диска.
const appCss = readFileSync(`${process.cwd()}/src/app.css`, 'utf8');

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
		// Фон и рамка — те же токены, что у Input, и фон не анимируется: при смене
		// темы поле не проходит через светлый фон.
		const input = ruleBody(inputSource, '.input-control');
		const trigger = ruleBody(dropdownSource, '.trigger');
		for (const prop of ['background', 'border', 'color']) {
			const pick = (b: string) => new RegExp(`(^|[\\s;])${prop}:\\s*([^;]+);`).exec(b)?.[2];
			expect(pick(trigger)).toBe(pick(input));
		}
		expect(/transition:([^;]+);/.exec(trigger)?.[1]).not.toMatch(/background/);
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

	it('global .field-input: router colours and radius, height and padding untouched', () => {
		const rule = /\.field-input,\s*\.field-select,\s*\.field-textarea\s*\{([^}]*)\}/.exec(appCss)?.[1] ?? '';
		expect(rule).toMatch(/border-radius:\s*3px/);
		expect(rule).toMatch(/border:\s*1px solid var\(--ndwu-color-gray-20\)/);
		expect(rule).toMatch(/background:\s*var\(--ndwu-color-gray-0\)/);
		expect(rule).toMatch(/padding:\s*0\.4375rem 0\.625rem/);
		expect(rule).not.toMatch(/(^|[\s;])height:/);
		const focus = /\.field-input:focus,\s*\.field-select:focus,\s*\.field-textarea:focus\s*\{([^}]*)\}/.exec(appCss)?.[1] ?? '';
		expect(focus).toMatch(/var\(--ndwu-color-brand-50\)/);
	});

	it('ChipCodesEditor: label on the top border, placeholder in the normal font', () => {
		const { container } = render(ChipCodesEditor, {
			label: 'Страны выхода (ISO)',
			values: [],
			codeLength: 2,
			placeholder: 'FI, DE…',
			onchange: () => {},
		});
		const caption = screen.getByText('Страны выхода (ISO)');
		expect(caption.closest('.chips-frame')).toBe(container.querySelector('.chips-frame'));
		expect(ruleBody(codesSource, '.frame-label')).toMatch(/position:\s*absolute/);
		expectRouterFrame(ruleBody(codesSource, '.chips'), 'min-height');
		expect(ruleBody(codesSource, '.chip-input::placeholder')).toMatch(/font-family:\s*var\(--font-sans\)/);
	});
});
