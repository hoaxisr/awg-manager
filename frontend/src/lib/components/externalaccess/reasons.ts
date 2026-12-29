// Причина порта и записи имени: ядро шлёт код (`PortReason`, `PublicationReason` в awgm-proto), слова — здесь.
import type { OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { worded, type ReasonTexts, type ReasonView } from '$lib/utils/reasonView';

/** Коды, у которых в словах ядра есть то, чего нет во фразе; у остальных они повторили бы её. */
const DETAILED = ['listener_unknown', 'iface_unread', 'router', 'ingress_busy', 'save_failed', 'long_uploads'];

function told(texts: ReasonTexts, reason: OpError): ReasonView {
	const view = worded(texts, reason);
	return DETAILED.includes(reason.code) ? view : { text: view.text };
}

const PORT: ReasonTexts = {
	no_wan: m.extaccess_reason_no_wan,
	unchecked: m.extaccess_reason_unchecked,
	listening: m.extaccess_reason_busy,
	listener_unknown: m.extaccess_reason_listener_unknown,
	gone: ({ wan }) => (wan ? m.extaccess_reason_gone_wan({ wan: String(wan) }) : m.extaccess_reason_gone()),
	edited: ({ wan }) => (wan ? m.extaccess_reason_edited_wan({ wan: String(wan) }) : m.extaccess_reason_edited()),
	closed: m.extaccess_reason_closed,
	list_unbound: ({ list, wan }) => m.extaccess_reason_list_unbound({ list: String(list), wan: String(wan) }),
	rule_disabled: ({ list }) => m.extaccess_reason_rule_disabled({ list: String(list) }),
	iface_unread: m.extaccess_reason_iface_unread,
	router: m.extaccess_reason_router,
};

const names = (foreign: () => string): ReasonTexts => ({
	no_keendns: m.extaccess_reason_no_keendns,
	foreign,
	drifted: m.extaccess_reason_drifted,
	unchecked: m.extaccess_reason_name_unchecked,
	ownerless: m.extaccess_reason_ownerless,
	no_right: m.extaccess_reason_no_right,
	router: m.extaccess_reason_router,
	ingress_busy: m.extaccess_reason_ingress_busy,
	save_failed: m.extaccess_reason_save_failed,
	long_uploads: m.extaccess_reason_long_uploads,
});

export const portReason = (reason: OpError) => told(PORT, reason);
export const panelReason = (name: string, reason: OpError) =>
	told(names(() => m.extaccess_panel_reason_foreign({ name })), reason);
export const publicationReason = (name: string, reason: OpError) =>
	told(names(() => m.extaccess_reason_foreign({ name })), reason);

/** Роутер не прочитан: отказ для `LoadError` — фраза внутри предложения, слова ядра под «Подробности». */
export function unreadRouter(reason: OpError): Error {
	const { text, raw } = publicationReason('', reason);
	const inline = text.charAt(0).toLowerCase() + text.slice(1).replace(/\.$/, '');
	return new Error(inline, raw === undefined ? undefined : { cause: new Error(raw) });
}
