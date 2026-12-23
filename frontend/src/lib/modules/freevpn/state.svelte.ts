// Реактивное состояние страницы модуля freevpn (WARP):
// загружается по запросу и обновляется по SSE-инвалидациям (без таймерного опроса, MODULES.md §6).
import { untrack } from 'svelte';
import { m } from '$lib/i18n';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { notifyActionFailure } from '$lib/utils/failure';
import {
	getState,
	getTargets,
	saveConfig as saveConfigApi,
	type FreeVpnConfigPatch,
	type FreevpnState,
	type ObfuscationSource,
	type TunnelTarget,
} from './api';
import { warpErrorCause } from './errors';
import { FREEVPN_STATE_RESOURCE } from './resources';

export class FreeVpnWarpState {
	data = $state<FreevpnState | null>(null);
	targets = $state<TunnelTarget[]>([]);
	obfuscationSources = $state<ObfuscationSource[]>([]);
	usedIpv4 = $state<string[]>([]);
	loadError = $state<unknown>(null);
	targetsError = $state<unknown>(null);
	targetsPending = $state(false);
	saving = $state(false);

	// Поколения запросов: поздний ответ прежнего запроса не затирает более новый (MODULES.md §6).
	#loadSeq = 0;
	#targetsSeq = 0;

	/** Имя известного туннеля модуля, использующего тот же открытый ключ, что и основной аккаунт. */
	accountKeyInUseBy = $derived.by(() => {
		const pub = this.data?.account?.publicKey?.trim() ?? '';
		if (!pub) return '';
		const match = this.data?.tunnelAccounts.find((entry) => entry.account.publicKey.trim() === pub);
		if (!match) return '';
		const target = this.targets.find((t) => t.id === match.tunnelId);
		return target?.name || match.tunnelId;
	});

	async reload(): Promise<void> {
		const seq = ++this.#loadSeq;
		try {
			const next = await getState();
			if (seq !== this.#loadSeq) return;
			this.data = next;
			this.loadError = null;
		} catch (e) {
			if (seq !== this.#loadSeq) return;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.loadError = warpErrorCause(e);
		}
	}

	async reloadTargets(): Promise<void> {
		const seq = ++this.#targetsSeq;
		try {
			const next = await getTargets();
			if (seq !== this.#targetsSeq) return;
			this.targets = next.targets;
			this.obfuscationSources = next.obfuscationSources;
			this.usedIpv4 = next.usedIpv4;
			this.targetsError = null;
		} catch (e) {
			if (seq !== this.#targetsSeq) return;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.targetsError = warpErrorCause(e);
		} finally {
			if (seq === this.#targetsSeq) this.targetsPending = false;
		}
	}

	async reloadAll(): Promise<void> {
		await Promise.all([this.reload(), this.reloadTargets()]);
	}

	/**
	 * Частичное сохранение настроек (`POST /config`, п. 4): отправляются только
	 * изменённые поля патча, не затирая соседние настройки.
	 */
	async saveConfig(
		patch: FreeVpnConfigPatch,
		onfail = (e: unknown) => notifyActionFailure(m.save_error_title(), e),
	): Promise<boolean> {
		if (!this.data) return false;
		this.saving = true;
		try {
			const updated = await saveConfigApi(patch);
			this.#loadSeq += 1;
			this.data = { ...this.data, config: updated };
			await this.reload();
			return true;
		} catch (e) {
			onfail(warpErrorCause(e));
			return false;
		} finally {
			this.saving = false;
		}
	}

	/** Первая загрузка и подписка на инвалидации ядра и модуля; возвращает отписку. */
	start(): () => void {
		return untrack(() => {
			this.targetsPending = true;
			void this.reloadAll();
			const offState = onResourceInvalidated(FREEVPN_STATE_RESOURCE, () => {
				void this.reload();
			});
			const offTunnels = onResourceInvalidated('tunnels', () => {
				void this.reloadTargets();
			});
			return () => {
				offState();
				offTunnels();
			};
		});
	}
}

export function createFreeVpnWarpState(): FreeVpnWarpState {
	return new FreeVpnWarpState();
}
