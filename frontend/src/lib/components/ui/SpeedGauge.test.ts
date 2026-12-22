import { afterEach, expect, it } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { locale } from '$lib/i18n';
import SpeedGauge from './SpeedGauge.svelte';

afterEach(() => locale.set('ru'));

it('скорость и единица — на языке интерфейса', async () => {
	render(SpeedGauge, { props: { value: 12.5 } });
	expect(screen.getByText('12,5')).toBeTruthy();
	expect(screen.getByText('Мбит/с')).toBeTruthy();
	locale.set('en');
	expect(await screen.findByText('12.5')).toBeTruthy();
	expect(screen.getByText('Mbit/s')).toBeTruthy();
});
