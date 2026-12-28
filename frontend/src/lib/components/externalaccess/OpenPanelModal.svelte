<!-- Имя, по которому панель откроется из интернета. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { openPanel } from '$lib/api/externalAccess';
	import { SaveError } from '$lib/components/layout';
	import { Button, Input, Modal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { isDnsLabel } from '$lib/utils/dnsLabel';
	import { Request } from '$lib/utils/request.svelte';

	interface Props {
		/** Имя роутера в KeenDNS. */
		domain: string;
		/** Название компонента по имени. */
		component: (name: string) => string;
		reload: () => Promise<void>;
		onClose: () => void;
	}

	let { domain, component, reload, onClose }: Props = $props();

	let typed = $state('awgm');
	const request = new Request();
	const name = $derived(typed.trim().toLowerCase());
	const valid = $derived(isDnsLabel(name));

	/** Отказ, который исправляют другим именем. */
	const refused = $derived.by(() => {
		const e = request.error;
		if (!(e instanceof ApiError)) return undefined;
		if (e.code === 'invalid_body') return m.extaccess_panel_err_reserved();
		if (e.details?.reason === 'foreign') return m.extaccess_panel_err_taken({ name });
		const holder = e.details?.holder;
		return typeof holder === 'string' ? m.extaccess_panel_err_held({ name, component: component(holder) }) : undefined;
	});

	async function open(): Promise<void> {
		if (request.busy) return;
		const done = await request.run(() => openPanel(name));
		await reload();
		if (done) onClose();
	}

	function close(): void {
		if (!request.busy) onClose();
	}
</script>

<Modal open size="sm" title={m.extaccess_panel_open_title()} onclose={close}>
	<p class="text">{m.extaccess_panel_open_text()}</p>
	<Input
		label={m.extaccess_panel_name()}
		value={typed}
		error={valid ? refused : m.extaccess_panel_err_name()}
		hint={m.extaccess_panel_address({ address: `https://${name}.${domain}` })}
		disabled={request.busy}
		spellcheck={false}
		maxlength={63}
		oninput={(v) => {
			typed = v;
			request.error = null;
		}}
		fullWidth
	/>
	<SaveError title={m.failure_not_done()} error={refused ? null : request.error} />
	{#snippet actions()}
		<Button variant="secondary" size="md" disabled={request.busy} onclick={close}>{m.common_cancel()}</Button>
		<Button variant="primary" size="md" disabled={!valid} loading={request.busy} onclick={open}>
			{m.extaccess_panel_open()}
		</Button>
	{/snippet}
</Modal>

<style>
	.text {
		margin: 0 0 18px;
		line-height: 1.4;
	}
</style>
