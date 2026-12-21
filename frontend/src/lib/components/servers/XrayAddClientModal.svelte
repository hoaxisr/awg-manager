<script lang="ts">
	// Окно «Добавить клиента VLESS»: имя; ключи создаёт сервер.
	import { api } from '$lib/api/client';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { Button, EditorShell, Input } from '$lib/components/ui';

	interface Props {
		onclose: () => void;
		onadded: () => void;
	}

	let { onclose, onadded }: Props = $props();

	let name = $state('');
	let busy = $state(false);
	let nameError = $state<UiText>('');
	let saveError = $state<UiText>('');

	async function add(): Promise<void> {
		if (busy) return;
		saveError = '';
		const remark = name.trim();
		nameError = remark ? '' : () => m.servers_xray_device_name_required();
		if (nameError) return;
		busy = true;
		try {
			const client = await api.addXrayClient(remark);
			notifications.success(m.servers_xray_device_added({ name: client.remark }));
			onadded();
			onclose();
		} catch (e) {
			const error = e instanceof Error ? e.message : m.servers_xray_device_add_failed();
			saveError = () => m.servers_vless_save_failed({ error });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={m.servers_xray_add_device_title()}
	description={m.servers_xray_device_key_hint()}
	dirty={name.trim() !== ''}
	locked={busy}
	{onclose}
>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			void add();
		}}
	>
		<Input
			label={m.servers_vless_client_name()}
			id="vless-client-name"
			placeholder={m.servers_xray_device_name_placeholder()}
			maxlength={64}
			error={uiText(nameError) || undefined}
			fullWidth
			bind:value={name}
		/>
	</form>
	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={add} loading={busy}>{m.common_add()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
