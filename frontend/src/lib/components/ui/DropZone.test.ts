import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, type ComponentProps } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import DropZone from './DropZone.svelte';

const children = createRawSnippet(() => ({ render: () => '<p>внутри</p>' }));
const file = new File(['x'], 'a.json');
const files = { dataTransfer: { types: ['Files'], files: [file] } };
const text = { dataTransfer: { types: ['text/plain'], files: [] } };

function show(props: Partial<ComponentProps<typeof DropZone>> = {}) {
	const ondropfile = vi.fn();
	const view = render(DropZone, { props: { ondropfile, title: 'Бросьте', children, ...props } });
	return { ...view, ondropfile, zone: screen.getByRole('presentation') };
}

describe('DropZone', () => {
	it('брошенный файл отдаётся, слой уходит', async () => {
		const { zone, ondropfile } = show();
		await fireEvent.dragEnter(zone, files);
		await fireEvent.dragEnter(zone, files);
		await fireEvent.drop(zone, files);
		expect(ondropfile).toHaveBeenCalledWith(file);
		expect(screen.queryByText('Бросьте')).toBeNull();
	});

	it('выключенная не берёт файл и слой не показывает', async () => {
		const { zone, ondropfile } = show({ enabled: false });
		await fireEvent.dragEnter(zone, files);
		expect(screen.queryByText('Бросьте')).toBeNull();
		await fireEvent.drop(zone, files);
		expect(ondropfile).not.toHaveBeenCalled();
	});

	it('не файл — без слоя', async () => {
		const { zone } = show();
		await fireEvent.dragEnter(zone, text);
		expect(screen.queryByText('Бросьте')).toBeNull();
	});

	it('guard не даёт браузеру открыть файл мимо области, без него — не трогает', async () => {
		const open = show();
		expect(await fireEvent.drop(window, files)).toBe(true);
		open.unmount();
		show({ guard: true });
		expect(await fireEvent.drop(window, files)).toBe(false);
	});
});
