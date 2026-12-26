import { describe, it, expect } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';

import ASCEditor from './ASCEditor.svelte';
import type { ASCParamsExtended } from '$lib/types';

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
