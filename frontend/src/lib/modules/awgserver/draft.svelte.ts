// Черновик настроек и маскировки одного сервера: общий для обеих закладок, уходит одним `PUT`.
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { isDirty, mergeForm } from '$lib/utils/formDraft';
import { Request } from '$lib/utils/request.svelte';
import { deleteServer, editServer, generateAsc } from './api';
import { breaking, formOf, settingsOf, type ServerForm } from './changes';
import type { ServerSettings, ServerView } from './types';

export class ServerDraft {
	/** Нет, пока сервер не прочитан. */
	form = $state<ServerForm | null>(null);
	/** Поля, какими они пришли от модуля: от них считаются правки. */
	#base = $state<ServerForm | null>(null);
	readonly saving = new Request();
	readonly generating = new Request();
	readonly removing = new Request();
	/** Ждёт согласия: что уйдёт и сколько клиентам выдавать заново. */
	confirm = $state.raw<{ body: ServerSettings; peers: number } | null>(null);

	dirty = $derived(!!this.form && !!this.#base && isDirty(this.form, this.#base));
	/** Адрес сервера не разобрать: сохранять нечего. */
	ready = $derived(!!this.form && settingsOf(this.form) !== null);
	/** Отказ о клиентах вне новой подсети — под полем адреса, прочие — у полосы. */
	outside = $derived(
		this.saving.error instanceof ApiError && this.saving.error.code === 'awgserver.peers_outside_subnet'
			? this.saving.error.message
			: undefined,
	);

	constructor(
		private readonly id: string,
		private readonly reread: () => Promise<void>,
	) {}

	/** Свежая запись: тронутое человеком остаётся, прочее обновляется. */
	take(server: ServerView): void {
		const next = formOf(server);
		if (!this.form || !this.#base) {
			this.#base = next;
			this.form = { ...next };
		} else mergeForm(this.form, this.#base, next);
	}

	cancel(): void {
		if (this.#base) this.form = { ...this.#base };
		this.saving.error = null;
	}

	async save(server: ServerView): Promise<void> {
		const body = this.form && settingsOf(this.form);
		if (!body || !this.dirty || this.saving.busy) return;
		if (server.peers.length > 0 && breaking(server, body).length > 0) this.confirm = { body, peers: server.peers.length };
		else await this.#send(body);
	}

	async agree(): Promise<void> {
		const agreed = this.confirm;
		this.confirm = null;
		if (agreed) await this.#send({ ...agreed.body, reissue: true });
	}

	async #send(body: ServerSettings): Promise<void> {
		const sent = { ...this.form! };
		const done = await this.saving.run(() => editServer(this.id, body));
		if (!done) {
			const e = this.saving.error;
			// Клиента добавили в другой вкладке: то же согласие по числам модуля.
			if (e instanceof ApiError && e.code === 'awgserver.reissue_needed') {
				this.confirm = { body, peers: Number(e.details?.peers) };
				this.saving.error = null;
			}
			return;
		}
		// Отправленное стало основой; ключ в форме не держим. Набранное во время запроса остаётся.
		if (this.form!.headerProtectionKey === sent.headerProtectionKey) this.form!.headerProtectionKey = '';
		this.#base = { ...sent, headerProtectionKey: '' };
		notifications.success(m.m_awgserver_saved());
		await this.reread();
	}

	/** Другие значения маскировки — в поля; на роутер они уйдут только «Сохранить». */
	async generate(): Promise<void> {
		await this.generating.run(async () => {
			// Поверх: в ответе только подобранное — тайминги 3.x и прочее остаются.
			Object.assign(this.form!, await generateAsc(this.id));
		});
	}

	async remove(): Promise<boolean> {
		const done = await this.removing.run(() => deleteServer(this.id));
		// Правки удалённого сервера не нужны: уход без вопроса.
		if (done) this.cancel();
		return done;
	}
}
