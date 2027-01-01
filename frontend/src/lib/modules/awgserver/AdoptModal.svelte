<!-- «Принять под управление»: что останется и чего не будет. Отказ модуля показан здесь же, окно не закрывается. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { Button, Modal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { adoptServer } from './api';
	import { serverHref } from './serverRows';
	import type { ForeignServer } from './types';

	let { server, onclose }: { server: ForeignServer; onclose: () => void } = $props();

	const request = new Request();

	async function adopt() {
		await request.run(async () => {
			const { id } = await adoptServer(server.ndms);
			await goto(serverHref(id));
		});
	}
</script>

<Modal open title={m.m_awgserver_adopt_title()} {onclose}>
	<div class="adopt">
		<p>{m.m_awgserver_adopt_text({ name: server.name })}</p>
		<h4>{m.m_awgserver_adopt_keeps()}</h4>
		<ul>
			<li>{server.port ? m.m_awgserver_adopt_keeps_port({ port: server.port }) : m.m_awgserver_adopt_keeps_all()}</li>
			<li>{m.m_awgserver_adopt_seen()}</li>
		</ul>
		<h4>{m.m_awgserver_adopt_loses()}</h4>
		<ul>
			<li>{m.m_awgserver_adopt_no_files()}</li>
		</ul>
		{#if request.error}
			<Plate tone="error" role="alert">{failureText(m.m_awgserver_adopt_failed(), request.error)}</Plate>
		{/if}
	</div>
	{#snippet actions()}
		<Button size="md" disabled={request.busy} onclick={onclose}>{m.common_cancel()}</Button>
		<Button size="md" variant="primary" loading={request.busy} onclick={() => void adopt()}>{m.m_awgserver_adopt_confirm()}</Button>
	{/snippet}
</Modal>

<style>
	.adopt {
		font-size: 14px;
		line-height: 1.45;
	}

	p {
		margin: 0;
	}

	h4 {
		margin: 16px 0 6px;
		font-size: 14px;
	}

	ul {
		margin: 0;
		padding-left: 18px;
		list-style: disc;
	}

	li + li {
		margin-top: 6px;
	}
</style>
