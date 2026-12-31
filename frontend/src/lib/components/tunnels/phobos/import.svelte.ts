// Импорт через PhobosWG: запрос, отказ и согласие на непроверенный сертификат панели. Вставленное не
// хранится нигде, кроме этого запроса.
import { ApiError } from '$lib/api/core';
import { tunnels } from '$lib/stores/tunnels';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import { importConfig, type ImportBody } from './api';
import { panelHost, type PhobosKind } from './detect';
import { importError } from './texts';

export interface CertAsk {
	host: string;
	reason: string;
	sha256: string;
}

export class PhobosImport {
	busy = $state(false);
	/** Отказ — под полем; вставленное остаётся в нём. */
	error = $state('');
	/** Панель, с которой сейчас забираем настройки. */
	waiting = $state('');
	cert = $state<CertAsk | null>(null);
	#body: ImportBody | null = null;

	/** Отказ прежнего ввода к новому не относится. */
	clear(): void {
		this.error = '';
	}

	/** id нового туннеля; `null` — не добавлен. */
	submit(kind: PhobosKind, content: string, name: string): Promise<string | null> {
		const named = name ? { name } : {};
		return this.#send(kind === 'link' ? { installLink: content, ...named } : { text: content, ...named });
	}

	/** Согласие на один запрос: тот же текст и показанный отпечаток (B35). */
	accept(): Promise<string | null> {
		const body = this.#body;
		const pin = this.cert?.sha256;
		this.cert = null;
		return body && 'installLink' in body && pin ? this.#send({ ...body, pin }) : Promise.resolve(null);
	}

	decline(): void {
		this.cert = null;
		this.#body = null;
	}

	async #send(body: ImportBody): Promise<string | null> {
		if (this.busy) return null;
		this.busy = true;
		this.error = '';
		const host = 'installLink' in body ? panelHost(body.installLink) : '';
		this.waiting = host;
		try {
			const { id, ignored } = await importConfig(body);
			this.#body = null;
			await tunnels.refetch();
			const name = tunnels.peek().data?.find((t) => t.id === id)?.name ?? 'PhobosWG';
			notifications.success(m.tunnel_added_on({ name }));
			if (ignored.length) notifications.warning(m.m_phobos_import_ignored({ keys: ignored.join(', ') }));
			return id;
		} catch (e) {
			if (e instanceof ApiError && e.code === 'phobos.cert_unverified' && e.details) {
				this.#body = body;
				this.cert = { host: String(e.details.host), reason: String(e.details.reason), sha256: String(e.details.sha256) };
			} else this.error = importError(e, host);
			return null;
		} finally {
			this.busy = false;
			this.waiting = '';
		}
	}
}
