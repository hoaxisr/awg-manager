import { derived, readable, type Readable } from 'svelte/store';
import { fircOwnsRouting, fircStatus, fircStatusError } from '$lib/stores/firc';
import { singboxRouter } from '$lib/stores/singboxRouter';
import { singboxStatus } from '$lib/stores/singbox';
import { subscriptionsStore } from '$lib/stores/subscriptions';
import { subscriptionsAvailability, type SubscriptionsAvailability } from '$lib/utils/tunnelTabVisibility';

type Base = Omit<Parameters<typeof subscriptionsAvailability>[0], 'listLoading' | 'savedCount'>;

const base: Readable<Base> = derived(
	[fircStatus, fircStatusError, singboxRouter.settings, singboxStatus],
	([$fircStatus, $fircError, $settings, $status]) => ({
		// Ни статуса firc, ни настроек: fircOwnsRouting(null, undefined) = false было бы
		// догадкой. Сбой статуса firc — не «грузится»: решают настройки, как в fircOwnsRouting.
		engineLoading: $fircStatus === null && $settings === null && $fircError === null,
		fircSelected: fircOwnsRouting($fircStatus, $settings?.routingEngine),
		singboxRunning: Boolean($status.data?.running),
		singboxInstalled: $status.data?.installed ?? false,
		singboxStatusLoading: $status.lastFetchedAt === 0 && ($status.status === 'idle' || $status.status === 'loading'),
	}),
);

// Список подписок решает только при неустановленном sing-box: подписка на стор
// (а с ней запрос списка из меню на каждой странице) — лишь тогда.
const needsList = (b: Base) => !b.engineLoading && !b.fircSelected && !b.singboxStatusLoading && !b.singboxInstalled;

/** Доступны ли «Подписки»: те же условия, что у вкладки sing-box в «Туннелях». */
export const subscriptionsAvailable: Readable<SubscriptionsAvailability> = readable<SubscriptionsAvailability>(
	'loading',
	(set) => {
		let current: Base | null = null;
		let list = { loading: true, count: 0 };
		let stopList: (() => void) | null = null;
		const update = () => {
			if (current) set(subscriptionsAvailability({ ...current, listLoading: list.loading, savedCount: list.count }));
		};
		const stopBase = base.subscribe((b) => {
			current = b;
			if (needsList(b) && !stopList) {
				stopList = subscriptionsStore.subscribe(($subs) => {
					list = {
						loading: $subs.data === null && ($subs.status === 'idle' || $subs.status === 'loading'),
						count: ($subs.data ?? []).length,
					};
					update();
				});
			} else if (!needsList(b) && stopList) {
				stopList();
				stopList = null;
			}
			update();
		});
		return () => {
			stopBase();
			stopList?.();
		};
	},
);
