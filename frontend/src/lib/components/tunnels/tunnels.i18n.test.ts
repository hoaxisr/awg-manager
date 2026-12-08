import { describe, it, expect, afterEach } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import ObfuscatorParams from './ObfuscatorParams.svelte';
import type { TunnelObfuscator } from '$lib/types';
import { locale } from '$lib/i18n';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

const obfuscator: TunnelObfuscator = {
	flavor: 'phobos',
	target: 'h:1',
	key: 'k',
	masking: 'STUN',
	maxDummy: 4,
	localPort: 39000,
};

describe('tunnels i18n', () => {
	it('ObfuscatorParams: подписи и параметризованная подсказка переключаются на английский', () => {
		render(ObfuscatorParams, { props: { obfuscator } });
		expect(screen.getByLabelText('Ключ')).toBeTruthy();
		expect(screen.getByLabelText('Маскировка')).toBeTruthy();
		expect(screen.getByText(/127\.0\.0\.1:39000\), релей — на сервер ниже\./)).toBeTruthy();

		locale.set('en');
		flushSync();

		expect(screen.getByLabelText('Key')).toBeTruthy();
		expect(screen.getByLabelText('Masking')).toBeTruthy();
		expect(screen.getByLabelText('Obfuscator server (host:port)')).toBeTruthy();
		expect(screen.getByText(/127\.0\.0\.1:39000\), and the relay to the server below\./)).toBeTruthy();
	});
});
