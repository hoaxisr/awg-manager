// Подмены запросов страниц прокси: сами стор и компоненты — настоящие.
import { fireEvent, screen } from '@testing-library/svelte';
import { flush } from '$lib/modules/firc/fixtures.test-helper';
import type { Node, Preview } from './api';

export { flush };

export const node = (key: string, over: Partial<Node> = {}): Node => ({
	key,
	source: 's1',
	name: key,
	protocol: 'vless',
	server: `${key}.example.org`,
	enabled: true,
	unsupported: null,
	notes: [],
	...over,
});

export const previewNode = (name: string, over: Partial<Preview['nodes'][number]> = {}): Preview['nodes'][number] => ({
	name,
	protocol: 'vless',
	server: 'x.example',
	unsupported: null,
	notes: [],
	countries: [],
	state: 'in',
	...over,
});

export const press = async (name: string | RegExp) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};

export const type = async (label: string | RegExp, value: string) => {
	await fireEvent.input(screen.getByLabelText(label), { target: { value } });
	await flush();
};
