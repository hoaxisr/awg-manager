import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

import ASCEditor from './ASCEditor.svelte';
import type { ASCParamsExtended } from '$lib/types';

vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

function params(): ASCParamsExtended {
	return {
		jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0,
		h1: '1', h2: '2', h3: '3', h4: '4',
		s3: 0, s4: 0, i1: '', i2: '', i3: '', i4: '', i5: '',
	};
}

describe('ASCEditor awg3 section', () => {
	it('renders the AWG 3.0 params when awg3 is true', () => {
		render(ASCEditor, { props: { params: params(), extended: true, awg3: true } });
		expect(screen.getByText('AmneziaWG 3.0')).toBeTruthy();
		expect(screen.getByPlaceholderText(/base64-ключ/)).toBeTruthy();
	});

	it('hides the AWG 3.0 params when awg3 is false', () => {
		render(ASCEditor, { props: { params: params(), extended: true, awg3: false } });
		expect(screen.queryByText('AmneziaWG 3.0')).toBeNull();
		expect(screen.queryByPlaceholderText(/base64-ключ/)).toBeNull();
	});
});

describe('ASCEditor fields', () => {
	// Сервер и системный туннель шлют объект параметров как есть: число не должно стать строкой.
	it('a typed number stays a number, an emptied field is null', async () => {
		const p = params();
		render(ASCEditor, { props: { params: p, extended: true } });
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '7' } });
		await fireEvent.input(screen.getByLabelText('S3'), { target: { value: '' } });
		expect([p.jc, p.s3]).toEqual([7, null]);
	});

	it('renders and edits params without the optional AWG 3.0 keys', async () => {
		const p = params();
		render(ASCEditor, { props: { params: p, extended: true, awg3: true } });
		await fireEvent.input(screen.getByLabelText('RekeyTimeout'), { target: { value: '5-7' } });
		expect(p.rekeyTimeout).toBe('5-7');
	});
});

describe('ASCEditor signature generator', () => {
	const pick = async (label: string, option: RegExp) => {
		await fireEvent.click(screen.getByLabelText(label));
		await fireEvent.click(screen.getByRole('option', { name: option }));
	};

	it('editor_fills_and_clears_rest', async () => {
		const p = { ...params(), i1: 'a', i2: 'b', i3: 'c', i4: 'd', i5: 'e' };
		render(ASCEditor, { props: { params: p, extended: true } });
		await pick('Протокол', /SIP/);
		await fireEvent.click(screen.getByText('Сгенерировать'));
		await waitFor(() => expect(p.i1).toMatch(/^<b 0x/));
		expect(p.i2).toMatch(/^<b 0x/);
		expect([p.i3, p.i4, p.i5]).toEqual(['', '', '']);
		expect([p.jc, p.h1]).toEqual([4, '1']);
	});

	it('own domain goes into the packet, a bad one is refused at the field', async () => {
		const p = { ...params(), i1: 'a', i2: 'b' };
		render(ASCEditor, { props: { params: p, extended: true } });
		await pick('Протокол', /DNS/);
		await pick('Пул доменов I1', /Свой домен/);
		const field = screen.getByLabelText('Свой домен / список');
		await fireEvent.input(field, { target: { value: 'localhost' } });
		await fireEvent.click(screen.getByText('Сгенерировать'));
		await waitFor(() => expect(field.getAttribute('aria-invalid')).toBe('true'));
		expect([p.i1, p.i2]).toEqual(['a', 'b']);

		await fireEvent.input(field, { target: { value: 'vk.com' } });
		expect(field.getAttribute('aria-invalid')).not.toBe('true');
		await fireEvent.click(screen.getByText('Сгенерировать'));
		// Метки QNAME: 2"vk" 3"com" 0.
		await waitFor(() => expect(p.i1).toContain('02766b03636f6d00'));
		expect(p.i2).toBe('');
		expect(screen.getByRole('status').textContent).toBe('Сгенерирована сигнатура «DNS Query» (vk.com)');
	});

	it('is absent where I1–I5 are not used', () => {
		render(ASCEditor, { props: { params: params(), extended: true, signature: false } });
		expect(screen.queryByLabelText('I1')).toBeNull();
		expect(screen.queryByText('Сгенерировать')).toBeNull();
	});
});
