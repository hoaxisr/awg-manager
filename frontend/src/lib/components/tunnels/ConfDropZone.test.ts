// Файл `.conf`, брошенный на список туннелей: подсказка, передача странице создания, отказы.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createRawSnippet } from 'svelte';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ goto: vi.fn(), error: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/api/tunnels', () => ({ BODY_MAX: 100 }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error } }));

import { takeHandedOver } from '$lib/utils/confFile';
import ConfDropZone from './ConfDropZone.svelte';

const HINT = 'Отпустите файл .conf';
const children = createRawSnippet(() => ({ render: () => '<p>список</p>' }));
const files = (...list: File[]) => ({ dataTransfer: { types: ['Files'], files: list } });
const zone = () => screen.getByRole('presentation');

beforeEach(() => {
	vi.clearAllMocks();
	render(ConfDropZone, { children });
});

describe('ConfDropZone', () => {
	it('подсказка держится над вложенными элементами и уходит с файлом', async () => {
		await fireEvent.dragEnter(zone(), files());
		await fireEvent.dragEnter(screen.getByText('список'), files());
		await fireEvent.dragLeave(zone(), files());
		expect(screen.getByText(HINT)).toBeTruthy();
		await fireEvent.dragLeave(zone(), files());
		expect(screen.queryByText(HINT)).toBeNull();
	});

	it('перетаскивание текста — не файл', async () => {
		const text = { dataTransfer: { types: ['text/plain'], files: [] } };
		await fireEvent.dragEnter(zone(), text);
		expect(screen.queryByText(HINT)).toBeNull();
		// `false` — обработано нами, `true` — оставлено браузеру.
		expect(await fireEvent.dragOver(zone(), text)).toBe(true);
		expect(await fireEvent.dragOver(zone(), files())).toBe(false);
	});

	it('файл — странице создания, один раз и не через адрес', async () => {
		await fireEvent.dragEnter(zone(), files());
		await fireEvent.drop(zone(), files(new File(['[Interface]'], 'home.conf')));
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/new'));
		expect(screen.queryByText(HINT)).toBeNull();
		expect(takeHandedOver()).toEqual({ name: 'home', content: '[Interface]' });
		expect(takeHandedOver()).toBeNull();
	});

	it.each([
		['слишком большой', 'x'.repeat(101)],
		['пустой', '  '],
	])('%s — отказ, со списка не уходим', async (_, text) => {
		await fireEvent.drop(zone(), files(new File([text], 'home.conf')));
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		expect(h.goto).not.toHaveBeenCalled();
		expect(takeHandedOver()).toBeNull();
	});
});
