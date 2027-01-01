<!-- Маскировка туннеля роутера: 16 полей и откуда их взять. Сохраняет страница. -->
<script lang="ts">
	import { Button, FileLink, Modal } from '$lib/components/ui';
	import AscField from '$lib/components/asc/AscField.svelte';
	import SignatureGenerator from '$lib/components/asc/SignatureGenerator.svelte';
	import type { RouterAsc } from '$lib/api/routerTunnels';
	import { notifications } from '$lib/stores/notifications';
	import { confAsc } from '$lib/utils/confAsc';
	import { readConfFile } from '$lib/utils/confFile';
	import { capitalize } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	interface Props {
		form: RouterAsc;
		awg3: boolean;
		/** Нет — маскировки нет и убирать нечего. */
		onclear?: () => void;
	}

	let { form = $bindable(), awg3, onclear }: Props = $props();

	const NUMBERS = ['jc', 'jmin', 'jmax', 's1', 's2', 's3', 's4'] as const;
	const HEADERS = ['h1', 'h2', 'h3', 'h4'] as const;
	const PACKETS = ['i1', 'i2', 'i3', 'i4', 'i5'] as const;

	let generator = $state(false);

	async function fromFile(picked: File): Promise<void> {
		const conf = await readConfFile(picked);
		if (!conf) return;
		const asc = confAsc(conf.content);
		if (!asc) notifications.error(m.router_card_conf_no_mask({ name: picked.name }));
		else Object.assign(form, asc);
	}
</script>

{#snippet field(key: keyof RouterAsc, number = false)}
	<AscField
		id={key}
		name={key}
		label={capitalize(key)}
		{number}
		value={form[key]}
		oninput={(v) => ((form[key] as string | number) = v)}
	/>
{/snippet}

<section class="kv-section">
	<h2 class="kv-title">{m.router_card_mask_title()}</h2>
	<p class="kv-desc">{m.router_card_mask_desc()}</p>
	{#if awg3}<p class="kv-desc">{m.router_card_awg3()}</p>{/if}

	<div class="numbers">
		{#each NUMBERS as k (k)}{@render field(k, true)}{/each}
		{#each HEADERS as k (k)}{@render field(k)}{/each}
	</div>
	<div class="packets">
		{#each PACKETS as k (k)}{@render field(k)}{/each}
	</div>

	<div class="kv-links">
		<Button variant="link" onclick={() => (generator = true)}>{m.router_card_generate()}</Button>
		<FileLink label={m.router_card_from_conf()} accept=".conf,text/plain,application/octet-stream" onpick={fromFile} />
		{#if onclear}
			<Button variant="link-danger" onclick={onclear}>{m.router_card_clear()}</Button>
		{/if}
	</div>
</section>

{#if generator}
	<Modal open title={m.router_card_generate()} size="sm" onclose={() => (generator = false)}>
		<SignatureGenerator
			idPrefix="router-"
			onpackets={(packets) => {
				Object.assign(form, packets);
				generator = false;
			}}
		/>
	</Modal>
{/if}

<style>
	.numbers {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
		align-items: start;
		gap: 20px 12px;
		margin: 20px 0;
	}

	.packets {
		display: flex;
		flex-direction: column;
		gap: 18px;
		margin-bottom: 8px;
	}
</style>
