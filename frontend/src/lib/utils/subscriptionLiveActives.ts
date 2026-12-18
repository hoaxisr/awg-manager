// Живой «сейчас активен» у подписок в авторежиме (urltest/fallback): указатель
// меняет сам sing-box. Общий опрос «Туннелей» (раздел Sing-box) и «Подписок».
import { api } from '$lib/api/client';
import type { Subscription } from '$lib/types';
import { isAutoSelectMode } from '$lib/utils/subscriptionMode';
import { startVisiblePoll } from '$lib/utils/visiblePoll';

// Указатель меняется не чаще urltest-интервала (IntervalSec, по умолчанию 60 с) —
// чаще 30 с опрашивать незачем.
const URLTEST_POLL_MS = 30_000;

/**
 * Ключ опроса — id включённых подписок в авторежиме. Перечитанный список с тем
 * же набором даёт ту же строку: эффект, зависящий от ключа, опрос не перезапускает.
 */
export function liveActiveIds(subscriptions: Subscription[]): string {
	return subscriptions
		.filter((s) => s.enabled && isAutoSelectMode(s.mode))
		.map((s) => s.id)
		.join(',');
}

/** Опрашивает активный сервер подписок из ключа liveActiveIds; возвращает остановку. */
export function watchLiveActives(ids: string, onChange: (actives: Record<string, string>) => void): () => void {
	if (ids === '') {
		onChange({});
		return () => {};
	}
	const list = ids.split(',');
	let cancelled = false;
	const stop = startVisiblePoll(async () => {
		const results = await Promise.all(
			list.map((id) =>
				api
					.getSubscriptionActiveNow(id)
					.then((r) => [id, r.now] as const)
					.catch(() => [id, ''] as const),
			),
		);
		if (cancelled) return;
		onChange(Object.fromEntries(results.filter(([, now]) => now)));
	}, URLTEST_POLL_MS);
	return () => {
		cancelled = true;
		stop();
	};
}
