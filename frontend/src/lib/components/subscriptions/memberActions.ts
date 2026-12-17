import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { singboxTunnels } from '$lib/stores/singbox';
import { subscriptionsStore } from '$lib/stores/subscriptions';
import { translateKnownError } from '$lib/utils/linkImportError';
import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
import { isAutoSelectMode, subscriptionModeLabel } from '$lib/utils/subscriptionMode';
import type { Subscription, SubscriptionMember } from '$lib/types';

/**
 * Ручной выбор активного сервера. В urltest бэкенд отвечает 409 — вместо вызова
 * подсказываем, как перейти на selector. true — выбор записан; ошибки API пробрасываются.
 */
export async function pickActiveMember(sub: Subscription, tag: string): Promise<boolean> {
	if (isAutoSelectMode(sub.mode)) {
		notifications.info(
			m.subscriptions_members_urltest_notice({ mode: subscriptionModeLabel(sub.mode) }),
			{ duration: 9000 },
		);
		return false;
	}
	if (tag === sub.activeMember) return false;
	await api.setSubscriptionActiveMember(sub.id, tag);
	return true;
}

/** Ошибки показываются уведомлением и пробрасываются (вызывающий решает про своё поле ошибки). */
export async function createTunnelFromMember(sub: Subscription, member: SubscriptionMember): Promise<void> {
	try {
		const created = await api.createTunnelFromSubscriptionMember(sub.id, member.tag);
		singboxTunnels.invalidate();
		const msg = created.kernelInterface
			? m.subscriptions_members_to_tunnel_created_iface({ tag: created.tag, iface: created.kernelInterface })
			: m.subscriptions_members_to_tunnel_created({ tag: created.tag });
		notifications.success(msg);
	} catch (e) {
		const err = e as {
			status?: number;
			body?: { code?: string; data?: { existingTag?: string } };
			message?: string;
		};
		if (err?.status === 409 && err?.body?.code === 'TUNNEL_DUPLICATE') {
			const existingTag = err.body.data?.existingTag;
			notifications.warning(
				existingTag
					? m.subscriptions_members_to_tunnel_duplicate({ tag: existingTag })
					: translateKnownError(err.message ?? m.subscriptions_members_to_tunnel_failed()),
			);
			return;
		}
		const msg = e instanceof Error ? translateKnownError(e.message) : m.subscriptions_members_to_tunnel_failed();
		notifications.error(msg);
		throw new Error(msg);
	}
}

export async function excludeMembers(sub: Subscription, tags: string[]): Promise<void> {
	await api.excludeSubscriptionMembers(sub.id, tags);
	subscriptionsStore.invalidate();
}

/**
 * 'deleted' — подписка исчезла вместе с последним сервером; 'referenced' — сервер
 * используется в маршрутизации (диалог уже показан). Прочие ошибки пробрасываются.
 */
export async function removeMember(sub: Subscription, tag: string): Promise<'ok' | 'deleted' | 'referenced'> {
	try {
		const updated = await api.removeSubscriptionMember(sub.id, tag);
		subscriptionsStore.invalidate();
		return updated === null ? 'deleted' : 'ok';
	} catch (e) {
		const name = sub.label || sub.selectorTag || sub.id;
		if (showOutboundReferencedError(e, name, m.tunnels_entity_subscription())) return 'referenced';
		throw e;
	}
}
