// Отказ смены или подтверждения адреса — по `details.reason`.
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { reasonText } from './failure';

const TEXTS: Record<string, () => string> = {
	port: m.address_err_port,
	fixed: m.address_fixed,
	pending: m.address_err_pending,
	interfaces_empty: m.address_err_interfaces_empty,
	interface_unknown: m.address_err_interface_unknown,
	interface_unread: m.address_err_interface_unread,
	interface_external: m.address_err_interface_external,
	interface_no_address: m.address_err_interface_no_address,
	port_busy: m.address_err_port_busy,
	bind: m.address_err_bind,
	publication_target: m.address_err_publication_target,
	module_port: m.address_err_module_port,
	ingress_port: m.address_err_ingress_port,
	router: m.address_err_router,
	store: m.address_err_store,
};

/** Для `SaveError`: он ждёт причину без заглавной буквы и точки. */
export function listenFailure(e: unknown): unknown {
	if (!(e instanceof ApiError)) return e;
	const text = listenErrorText(e).replace(/\.$/, '');
	return new Error(text.charAt(0).toLowerCase() + text.slice(1));
}

export function listenErrorText(e: unknown): string {
	if (!(e instanceof ApiError)) return reasonText(e);
	const reason = String(e.details?.reason ?? '');
	// Незнакомая причина — общий текст с сообщением ядра.
	return Object.hasOwn(TEXTS, reason) ? TEXTS[reason]() : m.address_err_other({ message: e.message });
}
