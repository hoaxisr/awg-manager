import { beforeEach, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { SingboxRouterSettings } from '$lib/types';

vi.mock('$lib/api/client', () => ({
	api: {
		getGeoFiles: vi.fn(async () => [{ type: 'geoip', path: '/geoip.dat' }]),
		getGeoTags: vi.fn(async () => [
			{ name: 'ru', count: 1 },
			{ name: 'us', count: 1 },
		]),
	},
}));
vi.mock('$lib/stores/bypassSet', async () => {
	const { readable } = await import('svelte/store');
	return { bypassSetStatus: readable({ data: null }) };
});

import BypassGeoIPTags from './BypassGeoIPTags.svelte';

const base: SingboxRouterSettings = { enabled: true, policyName: 'p1', snifferEnabled: false, wanAutoDetect: true };
const answers: Array<(ok: boolean) => Promise<void>> = [];
const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name: new RegExp(name) });
const checked = () => ['ru', 'us'].filter((name) => box(name).checked);

beforeEach(() => {
	answers.length = 0;
});

it.each([
	{ name: 'оба нажатия дошли', ok: true, left: ['ru', 'us'] },
	{ name: 'отказ первого убирает только его', ok: false, left: ['us'] },
])('два тега подряд: $name', async ({ ok, left }) => {
	const onPatch = vi.fn(
		(patch: Partial<SingboxRouterSettings>) =>
			new Promise<boolean>((resolve) =>
				answers.push(async (accepted) => {
					// Как настоящее сохранение: записанное видно в настройках до ответа.
					if (accepted) await view.rerender({ cfg: { ...base, ...patch } });
					resolve(accepted);
					await new Promise((r) => setTimeout(r));
				}),
			),
	);
	const view = render(BypassGeoIPTags, { props: { cfg: base, onPatch } });
	await waitFor(() => expect(box('ru')).toBeTruthy());

	await fireEvent.click(box('ru'));
	await fireEvent.click(box('us'));
	expect(checked()).toEqual(['ru', 'us']);

	await answers[0](ok);
	expect(checked()).toEqual(left);
	await waitFor(() => expect(answers).toHaveLength(2));
	await answers[1](true);
	expect(checked()).toEqual(left);
	expect(onPatch).toHaveBeenLastCalledWith({ bypassGeoipTags: left });
});
