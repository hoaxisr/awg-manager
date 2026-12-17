// Состояние и обработчики страницы «Туннели». Данные сторов страница отдаёт
// геттерами (sources), здесь — то, чем владеет страница: диалоги, флаги
// загрузки, импорт/экспорт, удаление. Объект целиком подходит и как контекст
// модалок, и как обработчики разделов.
import { goto } from '$app/navigation';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { isMockDevMode } from '$lib/env';
import { tunnels } from '$lib/stores/tunnels';
import { notifications } from '$lib/stores/notifications';
import { subscriptionsStore } from '$lib/stores/subscriptions';
import { getTrafficRates, subscribeTraffic } from '$lib/stores/traffic';
import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
import { externalActive } from '$lib/components/tunnels/tunnelPageSelectors';
import type { TunnelPageModalsContext } from '$lib/components/tunnels/tunnelPageModalsContext';
import type {
	AwgRowView,
	AwgSectionHandlers,
	EndpointScope,
	ExternalRowHandlers,
	SystemRowHandlers,
} from '$lib/components/tunnels/sections/awgRows';
import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';
import type {
	ExternalTunnel,
	SingboxTunnel,
	Subscription,
	SystemInfo,
	SystemTunnel,
	TunnelListItem,
	TunnelReferencedError,
} from '$lib/types';
import { nativewgUnavailableHint } from '$lib/utils/backendAvailability';
import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
import { resolveSubscriptionMemberTag, subscriptionName } from '$lib/utils/subscriptionMember';
import { isAutoSelectMode } from '$lib/utils/subscriptionMode';
import { isTunnelOn } from '$lib/utils/tunnelStatus';
import { startVisiblePoll } from '$lib/utils/visiblePoll';

type WizardPreselect = 'choose' | 'single' | 'inline' | 'url';
type Connectivity = { connected: boolean; latency: number | null };

export interface TunnelsPageSources {
	awgList(): TunnelListItem[];
	systemList(): SystemTunnel[];
	externalList(): ExternalTunnel[];
	singboxTunnelsList(): SingboxTunnel[];
	subscriptionsList(): Subscription[];
	connectivity(): Map<string, Connectivity>;
	sysInfo(): SystemInfo | null;
}

// Указатель «сейчас активен» меняет сам sing-box, и не чаще своего
// urltest-интервала (IntervalSec, по умолчанию 60 с) — чаще 30 с опрашивать незачем.
const URLTEST_POLL_MS = 30_000;

export class TunnelsPageState
	implements TunnelPageModalsContext, AwgSectionHandlers, SystemRowHandlers, ExternalRowHandlers
{
	#src: TunnelsPageSources;

	toggleLoading = $state<Record<string, boolean>>({});
	pingChecking = $state<Record<string, boolean>>({});
	deleteLoading = $state<Record<string, boolean>>({});
	deleteConfirmId = $state<string | null>(null);
	unlockConfirmId = $state<string | null>(null);
	referencedDetails = $state<TunnelReferencedError | null>(null);
	referencedTunnelName = $state('');
	detailId = $state<string | null>(null);
	singboxDetailTag = $state<string | null>(null);
	awgDiagnosticsTarget = $state<{ id: string; name: string; kind: 'awg' | 'system' } | null>(null);
	connectivitySettingsOpen = $state(false);
	connectivitySettingsTunnel = $state<TunnelListItem | null>(null);
	endpointVisibility = $state<Record<string, boolean>>({});
	adoptDialogOpen = $state(false);
	adoptingInterface = $state('');
	adoptError = $state('');
	adoptLoading = $state(false);
	confirmExternalDelete = $state<TunnelPageModalsContext['confirmExternalDelete']>(null);
	confirmExternalDeleteBusy = $state(false);
	dragOver = $state(false);
	importing = $state(false);
	exporting = $state(false);
	selectedBackend = $state<'nativewg' | 'kernel'>('nativewg');
	createModalOpen = $state(false);
	wizardPreselect = $state<WizardPreselect>('choose');
	pendingSubscriptionDelete = $state<string | null>(null);
	deletingSubscription = $state(false);
	liveActives = $state<Record<string, string>>({});
	trafficTick = $state(0);

	constructor(src: TunnelsPageSources) {
		this.#src = src;

		$effect(() => subscribeTraffic(() => (this.trafficTick += 1)));

		// Нет NativeWG, есть ядро — импорт по умолчанию в ядро.
		$effect(() => {
			const avail = src.sysInfo()?.backendAvailability;
			if (avail && !avail.nativewg && avail.kernel) this.selectedBackend = 'kernel';
		});

		$effect(() => {
			const urltestSubs = src.subscriptionsList().filter((s) => s.enabled && isAutoSelectMode(s.mode));
			if (urltestSubs.length === 0) {
				this.liveActives = {};
				return;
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
				this.liveActives = Object.fromEntries(results.filter(([, now]) => now));
			}, URLTEST_POLL_MS);
			return () => {
				cancelled = true;
				stop();
			};
		});
	}

	get awgList(): TunnelListItem[] {
		return this.#src.awgList();
	}
	get systemList(): SystemTunnel[] {
		return this.#src.systemList();
	}
	get singboxTunnelsList(): SingboxTunnel[] {
		return this.#src.singboxTunnelsList();
	}

	/** Системные, которые не дублируют управляемые панелью туннели. */
	readonly visibleSystemList = $derived.by(() => {
		const awg = this.#src.awgList();
		return this.#src
			.systemList()
			.filter((st) => !awg.some((mt) => (mt.ndmsName && mt.ndmsName === st.id) || (mt.interfaceName && mt.interfaceName === st.id)));
	});

	readonly subscriptionsActiveCards = $derived.by(() =>
		this.#src
			.subscriptionsList()
			// Selector-mode subs ship with activeMember="" — resolve first member instead of hiding the card.
			.filter((s) => s.enabled && (s.members?.length ?? 0) > 0)
			.map((s): SubscriptionActiveCardVM | null => {
				const tag = resolveSubscriptionMemberTag(s, this.liveActives[s.id] || null);
				let member = s.members?.find((mm) => mm.tag === tag);
				if (!member && isMockDevMode() && s.members?.length) {
					const first = s.members[0];
					member = tag ? { ...first, tag, label: first.label || tag } : first;
				}
				return member ? { subscription: s, activeMember: member } : null;
			})
			.filter((x): x is SubscriptionActiveCardVM => x !== null),
	);

	readonly subscriptionsListRows = $derived.by(() => {
		const active = new Set(this.subscriptionsActiveCards.map((c) => c.subscription.id));
		return this.#src.subscriptionsList().filter((s) => !active.has(s.id));
	});

	readonly pendingSubscriptionLabel = $derived.by(() => {
		const id = this.pendingSubscriptionDelete;
		if (!id) return '';
		const s = this.#src.subscriptionsList().find((x) => x.id === id);
		return s ? subscriptionName(s) : id;
	});

	readonly nativewgHint = $derived.by(() => {
		const info = this.#src.sysInfo();
		return info !== null && !info.backendAvailability?.nativewg ? nativewgUnavailableHint(info.nativewgReason) : '';
	});

	get rowView(): AwgRowView {
		return {
			endpointVisible: this.endpointVisible,
			connectivity: this.#src.connectivity(),
			pingChecking: this.pingChecking,
			toggleLoading: this.toggleLoading,
			deleteLoading: this.deleteLoading,
			latestRate: this.latestRate,
		};
	}

	// --- адрес сервера, трафик, сортировка ---

	endpointVisible = (scope: EndpointScope, id: string): boolean => this.endpointVisibility[`${scope}:${id}`] ?? false;

	toggleEndpointVisible = (scope: EndpointScope, id: string): void => {
		const key = `${scope}:${id}`;
		this.endpointVisibility = { ...this.endpointVisibility, [key]: !this.endpointVisibility[key] };
	};

	latestRate = (id: string): { rx: number; tx: number } => {
		void this.trafficTick;
		const rates = getTrafficRates(id);
		return { rx: rates.rx.at(-1) ?? 0, tx: rates.tx.at(-1) ?? 0 };
	};

	handleAwgSortChange = (key: AwgTunnelSortKey): void => awgTunnelTableSort.toggleSort(key);

	// --- детальные панели (?detail= / ?sbDetail=) ---

	syncFromUrl = (url: URL): void => {
		this.detailId = url.searchParams.get('detail') || null;
		this.singboxDetailTag = url.searchParams.get('sbDetail') || null;
	};

	#replaceUrl(set: [string, string] | null, ...remove: string[]): void {
		const url = new URL(window.location.href);
		if (set) url.searchParams.set(...set);
		for (const key of remove) url.searchParams.delete(key);
		history.replaceState(history.state, '', url);
	}

	openDetail = (id: string): void => {
		this.detailId = id;
		this.singboxDetailTag = null;
		this.#replaceUrl(['detail', id], 'sbDetail');
	};

	closeDetail = (): void => {
		this.detailId = null;
		this.#replaceUrl(null, 'detail');
	};

	openSingboxDetail = (tag: string): void => {
		this.singboxDetailTag = tag;
		this.detailId = null;
		this.#replaceUrl(['sbDetail', tag], 'detail');
	};

	closeSingboxDetail = (): void => {
		this.singboxDetailTag = null;
		this.#replaceUrl(null, 'sbDetail');
	};

	openAwgDiagnostics = (id: string, name: string, kind: 'awg' | 'system' = 'awg'): void => {
		this.awgDiagnosticsTarget = { id, name, kind };
	};

	closeAwgDiagnostics = (): void => {
		this.awgDiagnosticsTarget = null;
	};

	openConnectivitySettings = (tunnel: TunnelListItem): void => {
		this.connectivitySettingsTunnel = tunnel;
		this.connectivitySettingsOpen = true;
	};

	closeConnectivitySettings = (): void => {
		this.connectivitySettingsOpen = false;
		this.connectivitySettingsTunnel = null;
	};

	// --- туннели AWG ---

	markAsServer = async (id: string): Promise<void> => {
		try {
			await api.markServerInterface(id);
			// Системная строка уходит из списка туннелей — перечитать.
			tunnels.invalidate();
			notifications.success(m.tunnels_moved_to_servers({ name: id }));
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.tunnels_move_to_servers_failed());
		}
	};

	/** Проверка связи без флага «идёт проверка» — для автопроверки при открытии. */
	autoCheck = (id: string): void => {
		void api
			.checkConnectivity(id)
			.then((r) => tunnels.updateConnectivity(id, r.connected, r.latency ?? null))
			.catch(() => tunnels.updateConnectivity(id, false, null));
	};

	checkPing = async (id: string): Promise<void> => {
		if (this.pingChecking[id]) return;
		this.pingChecking[id] = true;
		try {
			const result = await api.checkConnectivity(id);
			tunnels.updateConnectivity(id, result.connected, result.latency ?? null);
		} catch {
			tunnels.updateConnectivity(id, false, null);
		} finally {
			this.pingChecking[id] = false;
		}
	};

	handleToggleOnOff = async (id: string): Promise<void> => {
		const tunnel = this.awgList.find((t) => t.id === id);
		if (!tunnel) return;
		// needs_start — не «включён»: переключатель выключен, клик запускает.
		const isOn = isTunnelOn(tunnel.status);
		this.toggleLoading = { ...this.toggleLoading, [id]: true };
		try {
			if (isOn) {
				await tunnels.stop(id);
				notifications.success(m.tunnels_stopped_toast());
			} else {
				await tunnels.start(id);
				notifications.success(m.tunnels_started_toast());
			}
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.common_error());
		} finally {
			const { [id]: _, ...rest } = this.toggleLoading;
			this.toggleLoading = rest;
		}
	};

	requestDelete = (id: string): void => {
		this.deleteConfirmId = id;
	};

	// Замок (#818): включение — сразу, снятие — через подтверждение, чтобы
	// защиту нельзя было снять случайным кликом.
	handleLockClick = (id: string): void => {
		if (this.awgList.find((t) => t.id === id)?.locked) {
			this.unlockConfirmId = id;
			return;
		}
		void this.#setLock(id, true);
	};

	async #setLock(id: string, locked: boolean): Promise<void> {
		try {
			await api.setTunnelLock(id, locked);
			notifications.success(locked ? m.tunnels_lock_on_toast() : m.tunnels_lock_off_toast());
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.tunnels_lock_failed());
		}
	}

	confirmUnlock = async (): Promise<void> => {
		const id = this.unlockConfirmId;
		this.unlockConfirmId = null;
		if (id) await this.#setLock(id, false);
	};

	handleDelete = async (id: string): Promise<void> => {
		this.deleteConfirmId = null;
		this.deleteLoading = { ...this.deleteLoading, [id]: true };
		try {
			const result = await tunnels.remove(id);
			if (result.success && result.verified) notifications.success(m.tunnels_deleted_toast());
			else notifications.error(m.tunnels_delete_unverified());
		} catch (e) {
			if (e instanceof Error && e.message === 'tunnel_referenced') {
				this.referencedDetails = (e as Error & { details: TunnelReferencedError }).details;
				this.referencedTunnelName = this.awgList.find((t) => t.id === id)?.name ?? id;
			} else {
				notifications.error(e instanceof Error ? e.message : m.tunnels_delete_failed());
			}
		} finally {
			const { [id]: _, ...rest } = this.deleteLoading;
			this.deleteLoading = rest;
		}
	};

	// --- импорт и экспорт AWG ---

	handleExportAll = async (): Promise<void> => {
		this.exporting = true;
		try {
			const blob = await api.exportAllTunnels();
			const { downloadBlob } = await import('$lib/utils/download');
			downloadBlob(blob, 'awg-tunnels.zip');
		} catch {
			notifications.error(m.tunnels_export_failed());
		} finally {
			this.exporting = false;
		}
	};

	handleDrop = (event: DragEvent): void => {
		event.preventDefault();
		this.dragOver = false;
		const file = event.dataTransfer?.files?.[0];
		if (file) this.#readAndImport(file);
	};

	handleDragOver = (event: DragEvent): void => {
		event.preventDefault();
		this.dragOver = true;
	};

	handleDragLeave = (): void => {
		this.dragOver = false;
	};

	handleFileSelect = (event: Event): void => {
		const file = (event.target as HTMLInputElement).files?.[0];
		if (file) this.#readAndImport(file);
	};

	#readAndImport(file: File): void {
		const reader = new FileReader();
		reader.onload = async (e) => {
			const content = e.target?.result as string;
			if (!content?.trim()) return;
			this.importing = true;
			try {
				const name = file.name.replace(/\.conf$/i, '');
				const tunnel = await tunnels.importConfig({ content, name, backend: this.selectedBackend });
				tunnel.warnings?.forEach((w) => notifications.warning(w));
				notifications.success(m.tunnels_imported());
				void goto(`/tunnels/${tunnel.id}`);
			} catch (err) {
				notifications.error(err instanceof Error ? err.message : m.tunnel_edit_import_error());
			} finally {
				this.importing = false;
			}
		};
		reader.readAsText(file);
	}

	// --- найденные интерфейсы ---

	handleAdoptClick = (interfaceName: string): void => {
		this.adoptingInterface = interfaceName;
		this.adoptDialogOpen = true;
	};

	handleAdopt = async (data: { content: string; name: string }): Promise<void> => {
		this.adoptLoading = true;
		this.adoptError = '';
		try {
			const adopted = await tunnels.adoptExternal(this.adoptingInterface, data.content, data.name);
			adopted.warnings?.forEach((w) => notifications.warning(w));
			notifications.success(m.tunnel_edit_imported());
			this.adoptDialogOpen = false;
		} catch (e) {
			this.adoptError = e instanceof Error ? e.message : m.tunnels_adopt_failed();
		} finally {
			this.adoptLoading = false;
		}
	};

	// Удаление чужого интерфейса необратимо и уносит адреса, маршруты и permit'ы
	// в политиках — подтверждение с описанием, по которому интерфейс опознают.
	handleExternalDelete = (interfaceName: string): void => {
		const ext = this.#src.externalList().find((t) => t.interfaceName === interfaceName);
		this.confirmExternalDelete = {
			interfaceName,
			label: ext?.description ? ` «${ext.description}»` : '',
			// Живой чужой туннель — отдельное предупреждение: снос оборвёт работающее.
			live: !!ext && externalActive(ext),
			conflictsWith: ext?.conflictsWith ?? '',
			address: ext?.addresses?.[0] ?? '',
		};
	};

	confirmExternalDeleteNow = async (): Promise<void> => {
		const target = this.confirmExternalDelete;
		if (!target) return;
		this.confirmExternalDeleteBusy = true;
		try {
			await api.deleteOrphanIface(target.interfaceName);
			notifications.success(m.tunnels_iface_deleted({ name: target.interfaceName }));
			this.confirmExternalDelete = null;
			await tunnels.refetch();
		} catch (e) {
			notifications.error(
				m.tunnels_iface_delete_failed({ name: target.interfaceName, error: e instanceof Error ? e.message : String(e) }),
			);
		} finally {
			this.confirmExternalDeleteBusy = false;
		}
	};

	handleForeignUnmark = async (interfaceName: string): Promise<void> => {
		try {
			await api.unmarkForeignIface(interfaceName);
			notifications.success(m.tunnels_unmark_done({ name: interfaceName }));
			await tunnels.refetch();
		} catch (e) {
			notifications.error(
				m.tunnels_unmark_failed({ name: interfaceName, error: e instanceof Error ? e.message : String(e) }),
			);
		}
	};

	// --- sing-box: мастер и подписки ---

	openWizard = (preselect: WizardPreselect): void => {
		this.wizardPreselect = preselect;
		this.createModalOpen = true;
	};

	requestSubscriptionDelete = (id: string): void => {
		this.pendingSubscriptionDelete = id;
	};

	confirmSubscriptionDelete = async (): Promise<void> => {
		const id = this.pendingSubscriptionDelete;
		if (!id || this.deletingSubscription) return;
		this.deletingSubscription = true;
		try {
			await api.deleteSubscription(id);
			this.pendingSubscriptionDelete = null;
			await subscriptionsStore.refetch();
		} catch (e) {
			if (showOutboundReferencedError(e, this.pendingSubscriptionLabel || id, m.tunnels_entity_subscription())) {
				this.pendingSubscriptionDelete = null;
			} else {
				notifications.error(e instanceof Error ? e.message : m.tunnels_subscription_delete_failed());
			}
		} finally {
			this.deletingSubscription = false;
		}
	};
}
