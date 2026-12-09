import { describe, it, expect } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import ObfuscatorImportForm from './ObfuscatorImportForm.svelte';

describe('ObfuscatorImportForm', () => {
	it('phobos: поле ссылки установки и предупреждение о TLS', () => {
		render(ObfuscatorImportForm);
		expect(screen.getByLabelText(/Ссылка установки/)).toBeTruthy();
		expect(screen.getByText(/сертификат панели не проверяется/i)).toBeTruthy();
		expect(screen.queryByLabelText(/^Ключ/)).toBeNull();
	});
});
