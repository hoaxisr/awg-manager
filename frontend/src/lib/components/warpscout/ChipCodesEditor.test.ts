import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { ruleFor } from '$lib/test-utils/cssRules';
import ChipCodesEditor from './ChipCodesEditor.svelte';
import codesSource from './ChipCodesEditor.svelte?raw';

describe('ChipCodesEditor frame', () => {
	afterEach(cleanup);

	it('label on the top border, placeholder in the normal font', () => {
		const { container } = render(ChipCodesEditor, {
			label: 'Страны выхода (ISO)',
			values: [],
			codeLength: 2,
			placeholder: 'FI, DE…',
			onchange: () => {},
		});
		const caption = screen.getByText('Страны выхода (ISO)');
		expect(caption.closest('.chips-frame')).toBe(container.querySelector('.chips-frame'));
		const plate = ruleFor(codesSource, '.frame-label', caption);
		expect(plate).toMatch(/position:\s*absolute/);
		// Как у ui/Input: одна строка с многоточием, над рамкой видна поверхность.
		expect(plate).toMatch(/max-width:\s*calc\(100% - 20px\)/);
		expect(plate).toMatch(/text-overflow:\s*ellipsis/);
		expect(plate).toMatch(/background:\s*linear-gradient\(transparent 50%, var\(--ndwu-color-gray-0\) 50%\)/);
		const chips = ruleFor(codesSource, '.chips', container.querySelector('.chips'));
		expect(chips).toMatch(/min-height:\s*40px/);
		expect(chips).toMatch(/border:\s*1px solid var\(--ndwu-color-gray-20\)/);
		const input = screen.getByPlaceholderText('FI, DE…');
		expect(ruleFor(codesSource, '.chip-input::placeholder', input)).toMatch(/font-family:\s*var\(--font-sans\)/);
	});
});
