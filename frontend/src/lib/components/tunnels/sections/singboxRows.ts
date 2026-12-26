import { formatBitRate } from '$lib/utils/format';

export function rateText(rate: { rx: number; tx: number }): string {
	return `↓ ${formatBitRate(rate.rx)} ↑ ${formatBitRate(rate.tx)}`;
}
