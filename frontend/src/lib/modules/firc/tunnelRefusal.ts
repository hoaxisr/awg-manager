// `fircd` проверяет набор целиком и называет виновный прокси: отказ из-за другого не показываем как свой.
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { errorView, type ErrorView } from './errors';
import { titleOf } from './tunnelCards';
import type { TunnelConfig } from './tunnelTypes';

/** Прокси из отказа, если это не `self`. */
export function otherTunnel(e: unknown, self?: string): string | undefined {
	const id = e instanceof ApiError && e.code === 'firc.daemon' ? e.details?.tunnel : undefined;
	return typeof id === 'string' && id !== self ? id : undefined;
}

export function tunnelRefusal(e: unknown, tunnels: TunnelConfig[], self?: string): ErrorView | null {
	const view = errorView(e);
	const id = otherTunnel(e, self);
	const other = tunnels.find((t) => t.id === id);
	return view && other ? { ...view, text: m.m_firc_refused_other({ name: titleOf(other) }) } : view;
}
