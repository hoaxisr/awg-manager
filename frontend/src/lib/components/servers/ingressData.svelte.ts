// Данные страниц «Серверов», которых нет в сторе servers: статусы VLESS,
// Telegram и CDN-диспетчера, настройки входящих sing-box и сегменты LAN.
// Каждая страница загружает только нужное; SSE перечитывает только то,
// что уже загружено. Таймеров нет.
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import { notifyActionFailure } from '$lib/utils/failure';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { createIngressMutationLock } from '$lib/utils/ingressMutation';
import type { XrayStatus, TgWebProxyStatus, CDNDispatcherConfig } from '$lib/types';

type StatusKey = 'xray' | 'tg' | 'dispatcher';

const errorText = (e: unknown) => (e instanceof Error ? e.message : m.common_error());

export class IngressData {
	xray = $state<XrayStatus | null>(null);
	tg = $state<TgWebProxyStatus | null>(null);
	dispatcher = $state<CDNDispatcherConfig | null>(null);
	singboxIngress = $state<string[]>([]);
	engine = $state<'sing-box' | 'firc'>('sing-box');
	/** singboxIngress прочитан хотя бы раз: до этого «выкл» — не данные, а пустое начальное значение. */
	ingressLoaded = $state(false);
	lanSegments = $state<{ value: string; label: string }[]>([]);
	loadError = $state<Record<StatusKey, string | null>>({ xray: null, tg: null, dispatcher: null });

	/** Последовательная запись ingressInterfaces (чтение-правка-запись без потерь). */
	readonly ingressLock = createIngressMutationLock();

	// Что страница уже запросила — только это перечитывает SSE.
	#loaded = new Set<StatusKey | 'ingress'>();
	// Номер последнего запроса по ключу: ответ, пришедший после более нового, отбрасывается.
	#seq: Record<StatusKey | 'ingress', number> = { xray: 0, tg: 0, dispatcher: 0, ingress: 0 };

	// Сбой перечитывания оставляет прежние данные: страница не проваливается
	// в ошибку из-за одного неудачного обновления.
	async #loadStatus<T>(key: StatusKey, fetch: () => Promise<T>, apply: (v: T) => void) {
		this.#loaded.add(key);
		const my = ++this.#seq[key];
		try {
			const v = await fetch();
			if (my !== this.#seq[key]) return;
			apply(v);
			this.loadError[key] = null;
		} catch (e) {
			if (my === this.#seq[key]) this.loadError[key] = errorText(e);
		}
	}

	loadXray() {
		return this.#loadStatus('xray', () => api.getXrayServerStatus(), (v) => (this.xray = v));
	}

	loadTg() {
		return this.#loadStatus('tg', () => api.getTgWebProxyStatus(), (v) => (this.tg = v));
	}

	loadDispatcher() {
		return this.#loadStatus('dispatcher', () => api.getDispatcherConfig(), (v) => (this.dispatcher = v));
	}

	async loadIngressSettings() {
		this.#loaded.add('ingress');
		const my = ++this.#seq.ingress;
		try {
			const s = await api.singboxRouterGetSettings();
			if (my !== this.#seq.ingress) return;
			this.singboxIngress = s.ingressInterfaces ?? [];
			this.engine = s.routingEngine === 'firc' ? 'firc' : 'sing-box';
			this.ingressLoaded = true;
		} catch (e) {
			if (my !== this.#seq.ingress) return;
			notifyActionFailure(m.servers_page_egress_load_failed(), e);
		}
	}

	async loadLanSegments() {
		try {
			const segs = await api.listManagedLANSegments();
			this.lanSegments = segs.map((s) => ({ value: s.name, label: s.label || s.name }));
		} catch {
			this.lanSegments = [];
		}
	}

	/** servers.ingress — правки и рантайм VLESS/Telegram/диспетчера; firc — смена движка. */
	subscribe(): () => void {
		const offIngress = onResourceInvalidated('servers.ingress', () => {
			if (this.#loaded.has('xray')) void this.loadXray();
			if (this.#loaded.has('tg')) void this.loadTg();
			if (this.#loaded.has('dispatcher')) void this.loadDispatcher();
			if (this.#loaded.has('ingress')) void this.loadIngressSettings();
		});
		const offFirc = onResourceInvalidated('firc', () => {
			if (this.#loaded.has('ingress')) void this.loadIngressSettings();
		});
		return () => {
			offIngress();
			offFirc();
		};
	}
}
