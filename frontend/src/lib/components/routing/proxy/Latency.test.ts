import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { formatMs } from '$lib/utils/format';
import Latency from './Latency.svelte';
import NodeFlag from './NodeFlag.svelte';
import Speed from './Speed.svelte';

afterEach(cleanup);
const bars = () => document.querySelectorAll('i.on').length;

describe('показатели узла', () => {
	// Мутации: сдвинуть порог; убрать число или подпись для чтеца; нарисовать «0 мс» вместо прочерка.
	it('says the delay in bars, a number and words', () => {
		for (const [ms, count, words] of [
			[140, 4, m.m_proxy_latency_good()],
			[141, 2, m.m_proxy_latency_slow()],
			[301, 1, m.m_proxy_latency_bad()],
		] as const) {
			render(Latency, { ms });
			expect(screen.getByText(formatMs(ms))).toBeInTheDocument();
			expect(screen.getByText(words)).toBeInTheDocument();
			expect(bars()).toBe(count);
			cleanup();
		}
		render(Latency, {});
		expect(screen.getByText('—')).toBeInTheDocument();
		expect(bars()).toBe(0);
	});

	// Мутации: мерить полосу от 100 Мбит; показать «0.0» без замера.
	it('draws the speed against the fastest', () => {
		render(Speed, { mbps: 93, max: 186 });
		expect(screen.getByText(m.m_proxy_mbps({ mbps: '93' }))).toBeInTheDocument();
		expect(document.querySelector('i')!.style.width).toBe('50%');
		cleanup();
		render(Speed, { max: 186 });
		expect(screen.getByText('—')).toBeInTheDocument();
		expect(document.querySelector('i')).toBeNull();
	});

	// Мутации: пустое место вместо глобуса; флаг без названия страны.
	it('shows a flag named after the country, a globe when unknown', () => {
		render(NodeFlag, { code: 'NL' });
		expect(screen.getByRole('img', { name: 'Нидерланды' })).toHaveTextContent('🇳🇱');
		cleanup();
		render(NodeFlag, { code: null });
		expect(screen.queryByRole('img', { name: /./ })).toBeNull();
		expect(document.querySelector('svg')).toBeInTheDocument();
	});
});
