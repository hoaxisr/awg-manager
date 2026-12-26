import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import Dropdown from './Dropdown.svelte';

vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

const options = [
	{ value: 'isp', label: 'Провайдер' },
	{ value: 'de', label: 'DE' },
];
const trigger = () => document.querySelector<HTMLButtonElement>('[aria-haspopup="listbox"]')!;
async function pick(name: string) {
	await fireEvent.click(trigger());
	await fireEvent.click(screen.getByRole('option', { name }));
}

/** Открывающий тег целиком: «>» внутри {…} его не закрывает. */
function tagAt(text: string, start: number): string {
	let depth = 0;
	for (let i = start; i < text.length; i++) {
		if (text[i] === '{') depth++;
		else if (text[i] === '}') depth--;
		else if (text[i] === '>' && depth === 0) return text.slice(start, i + 1);
	}
	return text.slice(start);
}

describe('Dropdown', () => {
	const onchange = vi.fn();
	beforeEach(() => onchange.mockReset());

	it('источник не изменился — показано прежнее, тот же пункт можно выбрать снова', async () => {
		render(Dropdown, { props: { value: 'isp', options, onchange } });
		await pick('DE');
		expect(trigger().textContent).toContain('Провайдер');
		await pick('DE');
		expect(onchange.mock.calls).toEqual([['de'], ['de']]);
		expect(trigger().textContent).toContain('Провайдер');
	});

	it('источник изменился — показано новое; выбор текущего ничего не сообщает', async () => {
		const props = $state({ value: 'isp', options, onchange });
		onchange.mockImplementation((v: string) => (props.value = v));
		render(Dropdown, { props });
		await pick('DE');
		expect(trigger().textContent).toContain('DE');
		await pick('DE');
		expect(onchange).toHaveBeenCalledOnce();
	});

	it('bind:value без onchange меняет значение у родителя', async () => {
		let bound = $state('isp');
		render(Dropdown, {
			props: {
				get value() {
					return bound;
				},
				set value(v) {
					bound = v;
				},
				options,
			},
		});
		await pick('DE');
		expect(bound).toBe('de');
		expect(trigger().textContent).toContain('DE');
	});

	it('нигде bind:value не стоит рядом с onchange: такой список не менял бы значение', () => {
		const files = import.meta.glob<string>('/src/**/*.svelte', { query: '?raw', import: 'default', eager: true });
		const tags = Object.entries(files).flatMap(([file, text]) =>
			[...text.matchAll(/<Dropdown\b/g)].map((hit) => ({ file, tag: tagAt(text, hit.index) })),
		);
		expect(tags.length).toBeGreaterThan(50);
		expect(tags.filter(({ tag }) => tag.includes('bind:value') && tag.includes('onchange'))).toEqual([]);
	});
});
