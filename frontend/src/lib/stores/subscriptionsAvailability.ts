import { derived, type Readable } from 'svelte/store';
import { fircOwnsRouting, fircStatus } from '$lib/stores/firc';
import { singboxRouter } from '$lib/stores/singboxRouter';
import { singboxStatus } from '$lib/stores/singbox';
import { subscriptionsStore } from '$lib/stores/subscriptions';
import { subscriptionsAvailability, type SubscriptionsAvailability } from '$lib/utils/tunnelTabVisibility';

/** Доступны ли «Подписки»: те же условия, что у вкладки sing-box в «Туннелях». */
export const subscriptionsAvailable: Readable<SubscriptionsAvailability> = derived(
	[fircStatus, singboxRouter.settings, singboxStatus, subscriptionsStore],
	([$fircStatus, $settings, $status, $subs]) =>
		subscriptionsAvailability({
			fircSelected: fircOwnsRouting($fircStatus, $settings?.routingEngine),
			singboxRunning: Boolean($status.data?.running),
			singboxInstalled: $status.data?.installed ?? false,
			singboxStatusLoading: $status.lastFetchedAt === 0 && ($status.status === 'idle' || $status.status === 'loading'),
			listLoading: $subs.data === null && ($subs.status === 'idle' || $subs.status === 'loading'),
			savedCount: ($subs.data ?? []).length,
		}),
);
