<script lang="ts">
	// Окно пользователя Telegram: создание (имя и необязательный секрет) или
	// переименование (user задан). Неизменённое окно просто закрывается.
	import { untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import type { TelegramUser } from '$lib/types';
	import { Button, EditorShell, Input } from '$lib/components/ui';
	import { isValidSecretInput } from '../telegram-proxy/tgProxyModel';

	interface Props {
		/** Переименовать этого пользователя; null — создать нового. */
		user: TelegramUser | null;
		/** Сколько пользователей уже есть — для имени по умолчанию. */
		usersCount: number;
		onclose: () => void;
		onsaved: () => void;
	}

	let { user, usersCount, onclose, onsaved }: Props = $props();

	const target = untrack(() => user);
	const savedName = target?.remark ?? '';
	let name = $state(savedName);
	let secret = $state('');

	const dirty = $derived(name.trim() !== savedName || secret.trim() !== '');

	let busy = $state(false);
	let nameError = $state<UiText>('');
	let secretError = $state<UiText>('');
	let saveError = $state<UiText>('');

	async function save(): Promise<void> {
		if (busy) return;
		nameError = secretError = saveError = '';
		const remark = name.trim();
		const sec = secret.trim();
		if (target) {
			if (!remark) {
				nameError = () => m.servers_tg_name_required();
				return;
			}
			if (remark === savedName) {
				onclose();
				return;
			}
		} else if (sec && !isValidSecretInput(sec)) {
			secretError = () => m.tg_user_secret_error();
			return;
		}
		busy = true;
		try {
			if (target) {
				await api.tgWebProxyAction('update_user', { user_id: target.id, remark });
			} else {
				await api.tgWebProxyAction('create_user', {
					// Имя по умолчанию — данные на роутере, не зависит от языка UI.
					remark: remark || `Пользователь ${usersCount + 1}`,
					...(sec ? { secret: sec } : {}),
				});
				notifications.success(m.servers_tg_user_added());
			}
			onsaved();
			onclose();
		} catch (e) {
			const msg =
				e instanceof Error ? e.message : target ? m.servers_tg_user_rename_error() : m.servers_tg_user_add_error();
			saveError = () => m.servers_tg_save_failed({ error: msg });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={target ? m.servers_tg_rename_user_title() : m.servers_tg_add_user_title()}
	description={target ? m.servers_tg_rename_user_desc() : m.servers_tg_add_user_hint()}
	{dirty}
	locked={busy}
	{onclose}
>
	<Input
		label={m.servers_tg_add_user_name_label()}
		placeholder={m.servers_tg_add_user_name_placeholder()}
		error={uiText(nameError) || undefined}
		disabled={busy}
		fullWidth
		bind:value={name}
	/>
	{#if !target}
		<Input
			label={m.tg_user_secret_optional_label()}
			help={m.tg_user_secret_hint()}
			placeholder={m.tg_user_secret_optional_placeholder()}
			spellcheck={false}
			error={uiText(secretError) || undefined}
			disabled={busy}
			fullWidth
			bind:value={secret}
		/>
	{/if}
	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
