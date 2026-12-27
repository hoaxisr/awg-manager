import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ruleFor } from '$lib/test-utils/cssRules';
import Input from './Input.svelte';
import Dropdown from './Dropdown.svelte';
import inputSource from './Input.svelte?raw';
import dropdownSource from './Dropdown.svelte?raw';
import frameSource from './FieldFrame.svelte?raw';

/** Правила вида поля в FieldFrame. */
const BOX = ':global(.field-box.field-box)';
const FOCUS = ':global(input.field-box:focus), :global(button.field-box:focus-visible), :global(.field-box.lines:focus-within), :global(.field-box.field-box.open)';

// Поле как у роутера: белое, рамка 1px токеном границы, радиус 3px, высота 40px.
function expectRouterFrame(body: string): void {
	expect(body).toMatch(new RegExp(`(^|[\\s;])height:\\s*40px`));
	expect(body).toMatch(/border-radius:\s*var\(--radius-xs\)/);
	expect(body).toMatch(/border:\s*1px solid var\(--ndwu-color-gray-20\)/);
	expect(body).toMatch(/background:\s*var\(--ndwu-color-gray-0\)/);
}

/**
 * Подпись на рамке не ломает соседей: место над полем занято самим полем,
 * длинная подпись — одной строкой с многоточием, «?» не сжимается, плашка
 * над рамкой прозрачна (видна любая поверхность), при disabled — приглушена.
 */
function expectLabelOnBorder(root: HTMLElement): void {
	const field = root.querySelector('.field');
	expect(ruleFor(frameSource, '.field.labelled', field)).toMatch(/padding-top:\s*9px/);
	const plate = ruleFor(frameSource, '.field-label', root.querySelector('.field-label'));
	expect(plate).toMatch(/position:\s*absolute/);
	expect(plate).toMatch(/max-width:\s*calc\(100% - 20px\)/);
	expect(plate).toMatch(/background:\s*linear-gradient\(transparent 50%, var\(--ndwu-color-gray-0\) 50%\)/);
	const caption = ruleFor(frameSource, '.field-caption', root.querySelector('.field-caption'));
	expect(caption).toMatch(/white-space:\s*nowrap/);
	expect(caption).toMatch(/text-overflow:\s*ellipsis/);
	expect(caption).toMatch(/min-width:\s*0/);
	expect(ruleFor(frameSource, '.field-label :global(.param-help)', root.querySelector('.param-help'))).toMatch(/flex-shrink:\s*0/);
	// Зона нажатия «?» под палец не заходит на поле: касание поля достаётся полю.
	expect(ruleFor(frameSource, '.field-label :global(.hit-area::after)', root.querySelector('.param-help-trigger'))).toMatch(/bottom:\s*0/);
	expect(ruleFor(frameSource, '.is-disabled .field-label', root.querySelector('.field-label'))).toMatch(/opacity:\s*0\.5/);
}

describe('router-style field frame', () => {
	afterEach(cleanup);

	it('Input: 40px frame, label on the top border', () => {
		const { container } = render(Input, { label: 'Адрес', id: 'a', help: 'пояснение', disabled: true });
		expectRouterFrame(ruleFor(frameSource, BOX, screen.getByLabelText('Адрес')));
		expect(screen.getByText('Адрес').closest('.control')).toBe(container.querySelector('.control'));
		expectLabelOnBorder(container);
	});

	it('Input with several lines: the frame is around the text, which scrolls below the label', () => {
		render(Input, { label: 'Сайты', rows: 4 });
		const lines = screen.getByLabelText('Сайты');
		const frame = lines.closest('.input-control');
		expect([lines.tagName, frame === lines]).toEqual(['TEXTAREA', false]);
		expect(ruleFor(inputSource, '.input-control.lines', frame)).toMatch(/height:\s*auto/);
		// Верхний отступ — рамкой поля: она, в отличие от padding, не прокручивается.
		const text = ruleFor(inputSource, '.lines textarea', lines);
		expect(text).toMatch(/border-width:\s*10px 0 0/);
		expect(text).toMatch(/padding:\s*0 12px 10px/);
		lines.focus();
		expect(ruleFor(frameSource, FOCUS, frame)).toMatch(/var\(--ndwu-color-brand-50\)/);
	});

	it('Input without a label reserves no space above the frame', () => {
		const { container } = render(Input, { ariaLabel: 'Адрес' });
		expect(container.querySelector('.field')?.matches('.field.labelled')).toBe(false);
	});

	it('Dropdown: same frame as Input, label on the top border', async () => {
		const { container } = render(Dropdown, {
			label: 'Маршрут',
			help: 'пояснение',
			disabled: true,
			error: 'ошибка',
			options: [{ value: 'a', label: 'A' }],
		});
		const trigger = screen.getByLabelText<HTMLButtonElement>('Маршрут');
		expect(trigger.tagName).toBe('BUTTON');
		const rule = ruleFor(frameSource, BOX, trigger);
		expectRouterFrame(rule);
		expect(ruleFor(frameSource, ':global(.field.has-error .field-box)', trigger)).toMatch(/var\(--ndwu-color-red-40\)/);
		expect(/transition:([^;]+);/.exec(rule)?.[1]).not.toMatch(/background/);
		// Вид поля — из одного места: вызывающие его не переопределяют.
		for (const [source, own] of [[inputSource, '.input-control'], [dropdownSource, '.trigger']]) {
			expect(ruleFor(source, own, document.createRange().createContextualFragment(`<i class="${own.slice(1)}"></i>`).firstElementChild)).not.toMatch(/(^|[\s;])(background|border|height|border-radius|color|font-size):/);
		}
		expectLabelOnBorder(container);
	});

	it('Dropdown: open trigger takes the brand border', async () => {
		// Открытая панель следит за размером поля; в jsdom ResizeObserver нет.
		vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
		render(Dropdown, { label: 'Маршрут', options: [{ value: 'a', label: 'A' }] });
		const trigger = screen.getByLabelText<HTMLButtonElement>('Маршрут');
		await fireEvent.click(trigger);
		expect(ruleFor(frameSource, FOCUS, trigger)).toMatch(/var\(--ndwu-color-brand-50\)/);
		vi.unstubAllGlobals();
	});

	it('Dropdown: placeholder stays on one line with an ellipsis', () => {
		const { container } = render(Dropdown, { placeholder: '— Выберите туннель —', options: [{ value: 'a', label: 'A' }] });
		const rule = ruleFor(dropdownSource, '.trigger-placeholder', container.querySelector('.trigger-placeholder'));
		expect(rule).toMatch(/white-space:\s*nowrap/);
		expect(rule).toMatch(/overflow:\s*hidden/);
		expect(rule).toMatch(/text-overflow:\s*ellipsis/);
	});

	it('Dropdown without a label is a plain framed field', () => {
		const { container } = render(Dropdown, { options: [{ value: 'a', label: 'A' }] });
		expect(container.querySelector('.field-label')).toBeNull();
		expect(container.querySelector('.field')?.matches('.field.labelled')).toBe(false);
	});

});
