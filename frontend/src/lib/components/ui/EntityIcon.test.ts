import { fireEvent, render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { brandIcons } from './brandIcons.gen';
import EntityIcon from './EntityIcon.svelte';
import { FLAGS, MARKS } from './entityIcons';

const show = (name: string | undefined) => {
	const { container } = render(EntityIcon, { name });
	return container.querySelector<HTMLElement>('.tile')!;
};
const kind = (name: string | undefined) => ['mark', 'flag', 'brand'].find((k) => show(name).classList.contains(k));

describe('EntityIcon', () => {
	it('a sign, a flag and a service are drawn each in its own way', () => {
		expect([kind('zap'), kind('flag-de'), kind('youtube')]).toEqual(['mark', 'flag', 'brand']);
		expect(show('flag-de').querySelectorAll('path')).toHaveLength(FLAGS.de.length);
		expect(show('youtube').querySelector('path')!.getAttribute('d')).toBe(brandIcons.youtube.path);
	});

	it('an unknown name and no name are the common sign', () => {
		const common = show('layers').innerHTML;
		for (const name of [undefined, '', 'no such', 'dashboard.', 'dashboard.svg!..', 'lucide.a!b', 'orz3.No!a']) {
			expect([name, show(name).innerHTML === common]).toEqual([name, true]);
		}
		expect(show('zap').innerHTML).not.toBe(common);
	});

	it('a service written with capitals, as FIRC does, is the same service', () => {
		expect(show('YouTube').innerHTML).toBe(show('youtube').innerHTML);
	});

	// Мутации: без `onerror`; отказ помнить не по имени → красный.
	it('a catalog picture that did not load is the common sign, the next one is tried again', async () => {
		const { container, rerender } = render(EntityIcon, { name: 'dashboard.svg!netflix' });
		const img = () => container.querySelector('img');
		expect(img()!.src).toMatch(/\/dashboard-icons\/.*\/svg\/netflix\.svg$/);
		expect(img()!.getAttribute('referrerpolicy')).toBe('no-referrer');
		await fireEvent.error(img()!);
		expect([img(), container.querySelector('.tile')!.innerHTML]).toEqual([null, show('layers').innerHTML]);
		await rerender({ name: 'lucide.house' });
		expect(img()!.classList.contains('dim')).toBe(true);
	});

	it('says nothing by itself: the name stands beside', () => {
		expect(show('youtube').getAttribute('aria-hidden')).toBe('true');
	});

	it('a dark service is marked for the dark theme, a bright one is not', () => {
		const dim = (name: string) => show(name).querySelector('svg')!.classList.contains('dim');
		expect([dim('github'), dim('x'), dim('youtube'), dim('telegram')]).toEqual([true, true, false, false]);
	});

	// Имя уходит в модуль: `check_icon` (rust/crates/awgm-mod-shoes/src/data/model.rs) примет не всякое.
	it('every name is one the component accepts, and one means one picture', () => {
		const names = [...Object.keys(MARKS), ...Object.keys(FLAGS).map((x) => `flag-${x}`), ...Object.keys(brandIcons)];
		expect(names.filter((x) => !/^[a-z0-9-]{1,32}$/.test(x))).toEqual([]);
		expect(new Set(names).size).toBe(names.length);
	});
});
