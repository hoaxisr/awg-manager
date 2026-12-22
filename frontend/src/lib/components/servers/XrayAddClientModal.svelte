<script lang="ts">
	// Окно «Добавить клиента VLESS»: имя; ключи создаёт сервер.
	import { api } from '$lib/api/client';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { SaveError } from '$lib/components/layout';
	import { Button, EditorShell, Input } from '$lib/components/ui';

	interface Props {
		onclose: () => void;
		onadded: () => void;
	}

	let { onclose, onadded }: Props = $props();

	let name = $state('');
	let busy = $state(false);
	let nameError = $state<UiText>('');
	let saveError = $state.raw<unknown>(null);

	async function add(): Promise<void> {
		if (busy) return;
		saveError = null;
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
			saveError = e;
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
	<SaveError error={saveError} />

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={add} loading={busy}>{m.common_add()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
