import { m } from '$lib/i18n';
import { formatBytes } from '$lib/utils/format';
import type { SingboxInstallProgressEvent, UpdateProgressEvent } from '$lib/api/events';

type Frame = SingboxInstallProgressEvent | UpdateProgressEvent;

export function downloadPercent(p: Frame | null): number | null {
	if (!p || (p.phase !== 'download' && p.phase !== 'retry') || p.total <= 0) return null;
	return Math.min(100, Math.floor(100 * p.downloaded / p.total));
}

export function downloadLabel(p: Frame | null): string {
	if (!p) return '';
	const downloaded = formatBytes(p.downloaded);
	const pct = downloadPercent(p);
	switch (p.phase) {
		case 'retry':
			return m.settings_download_retry({ downloaded });
		case 'download':
			return pct === null
				? m.settings_integrations_phase_downloading({ downloaded })
				: m.settings_integrations_phase_downloading_pct({ pct, downloaded, total: formatBytes(p.total) });
		case 'activate':
			return m.settings_integrations_phase_installing();
		case 'stop':
			return m.settings_integrations_phase_stopping();
		case 'start':
			return m.settings_integrations_phase_starting();
		case 'done':
			return m.common_done();
		case 'error':
			return 'error' in p && p.error ? m.settings_integrations_phase_error_detail({ error: p.error }) : m.common_error();
		default:
			return '';
	}
}

export function retainedHint(input: unknown): string {
	const e = input as { code?: string; body?: { code?: string; data?: {
		retained?: 'partial' | 'ready'; retryable?: boolean; retryAfterSeconds?: number;
	} } };
	const data = e?.body?.data;
	const parts: string[] = [];
	if (data?.retained === 'ready') parts.push(m.settings_download_ready());
	else if (data?.retained === 'partial') {
		parts.push(data?.retryable === false || data?.retryAfterSeconds
			? m.settings_download_saved() : m.settings_download_partial());
	}
	if (data == null && (e?.body?.code ?? e?.code) === 'DOWNLOAD_PARTIAL') {
		parts.push(m.settings_download_interrupted());
	}
	if (data?.retryAfterSeconds) parts.push(m.settings_download_wait({ seconds: data.retryAfterSeconds }));
	return parts.join(' ');
}

// The localized retained hint already conveys this information.
export function downloadCause(message: string): string {
	return message.replace(/partial download saved: /gi, '');
}
