// Сообщение об AWG Manager 3 показывается, пока его не закрыли, и больше в этом браузере не появляется.
import { beforeEach, expect, it } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import WelcomeBanner from './WelcomeBanner.svelte';

beforeEach(() => localStorage.clear());

// Мутации: не читать отметку при открытии; не писать её при закрытии → красный.
it('AWG Manager 3: закрыли — не появится и после перезагрузки', async () => {
	const first = render(WelcomeBanner);
	expect(screen.getByRole('link', { name: m.layout_v3_link() }).getAttribute('href')).toBe('https://awgm.hoaxisr.ru/3/');
	await fireEvent.click(screen.getByRole('button', { name: m.layout_welcome_hide_aria() }));
	expect(screen.queryByText(m.layout_v3_title())).toBeNull();
	first.unmount();
	render(WelcomeBanner);
	expect(screen.queryByText(m.layout_v3_title())).toBeNull();
});
