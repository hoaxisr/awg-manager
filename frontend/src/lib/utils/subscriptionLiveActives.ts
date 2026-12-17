// Живой «сейчас активен» у подписок в авторежиме (urltest/fallback): указатель
// меняет сам sing-box. Общий опрос «Туннелей» (раздел Sing-box) и «Подписок».
import { api } from '$lib/api/client';
import type { Subscription } from '$lib/types';
import { isAutoSelectMode } from '$lib/utils/subscriptionMode';
import { startVisiblePoll } from '$lib/utils/visiblePoll';

// Указатель меняется не чаще urltest-интервала (IntervalSec, по умолчанию 60 с) —
// чаще 30 с опрашивать незачем.
const URLTEST_POLL_MS = 30_000;

/** Опрашивает активный сервер включённых подписок в авторежиме; возвращает остановку. */
export function watchLiveActives(subscriptions: Subscription[], onChange: (actives: Record<string, string>) => void): () => void {
	const urltestSubs = subscriptions.filter((s) => s.enabled && isAutoSelectMode(s.mode));
	if (urltestSubs.length === 0) {
		onChange({});
		return () => {};
	}
	let cancelled = false;
	const stop = startVisiblePoll(async () => {
		const results = await Promise.all(
			urltestSubs.map((s) =>
				api
					.getSubscriptionActiveNow(s.id)
					.then((r) => [s.id, r.now] as const)
					.catch(() => [s.id, ''] as const),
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
