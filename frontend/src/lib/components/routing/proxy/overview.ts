// Прокси строкой на «Обзоре»: к этой форме данные приводит модуль, рисует «Обзор».
import { m } from '$lib/i18n';

export interface OverviewProxy {
	id: string;
	name: string;
	href: string;
	/** Вид и число узлов; у обхода без сервера — свои слова. */
	meta: string;
	badge?: { state: 'ok' | 'off' | 'warn' | 'err'; text: string };
	/** Узел, по которому идёт трафик. */
	via?: string;
	ms?: number;
	/** Узел проверен и не ответил. */
	silent?: boolean;
	on: boolean;
	busy: boolean;
	locked: boolean;
}

export interface OverviewProxies {
	rows: OverviewProxy[];
	/** Страница всех прокси. */
	href: string;
	/** `undefined` — добавить нельзя: кнопки нет. */
	add?: string;
	/** Отказ последнего переключения. */
	error?: string;
	toggle: (id: string, on: boolean) => void;
}

/** «Подписка · Узлов: 14»; узел один — без счёта. */
export function proxyMeta(kinds: ReadonlySet<'link' | 'subscription'>, nodes: number): string {
	const kind = kinds.size > 1 ? m.m_proxy_by_both() : kinds.has('link') ? m.m_proxy_kind_links() : kinds.has('subscription') ? m.m_proxy_kind_subscription() : m.m_proxy_no_sources();
	return nodes > 1 ? `${kind} · ${m.m_proxy_sub_nodes({ count: nodes })}` : kind;
}
