<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, FieldHint } from '$lib/components/ui';

	interface Props {
		busy: boolean;
		onconnect: () => void;
		onimport: (confs: string[]) => void;
		/** Вставленные конфиги: хранит владелец, чтобы пережили смену вкладки. */
		raw?: string;
	}

	let { busy, onconnect, onimport, raw = $bindable('') }: Props = $props();

	let accepted = $state(false);
	let fileInputEl = $state<HTMLInputElement | null>(null);

	// Несколько конфигов подряд в одном поле делятся по [Interface].
	const confs = $derived(
		raw
			.split(/(?=^\s*\[Interface\])/im)
			.map((c) => c.trim())
			.filter((c) => c.length > 0),
	);

	async function onFiles(e: Event): Promise<void> {
		const input = e.currentTarget as HTMLInputElement;
		try {
			const texts = await Promise.all([...(input.files ?? [])].map((f) => f.text()));
			raw = [raw.trim(), ...texts.map((t) => t.trim())].filter(Boolean).join('\n\n');
		} finally {
			input.value = '';
		}
	}
</script>

<div class="kv-plate proton-connect">
	<section class="block">
		<b>{m.proton_free_title()}</b>
		<div class="disclaimer">
			<p>
				{m.proton_disclaimer_who()}
				<a href="https://t.me/warp_1_1_1_1" target="_blank" rel="noopener noreferrer">t.me/warp_1_1_1_1</a>).
				{m.proton_disclaimer_not()}
			</p>
			<p>{m.proton_disclaimer_gets()}</p>
			<p>{m.proton_disclaimer_risk()}</p>
			<p>{m.proton_disclaimer_own()}</p>
		</div>
		<label class="accept">
			<input type="checkbox" bind:checked={accepted} />
			<span>{m.proton_disclaimer_accept()}</span>
		</label>
		<div>
			<Button variant="primary" disabled={!accepted || busy} loading={busy} onclick={onconnect}>
				{m.proton_free_connect()}
			</Button>
		</div>
	</section>

	<section class="block">
		<b>{m.proton_custom_title()}</b>
		<input bind:this={fileInputEl} type="file" accept=".conf,.txt" multiple class="file-hidden" onchange={onFiles} />
		<div class="head-row">
			<span class="field-label-row">
				<label class="field-label" for="proton-confs">{m.proton_custom_paste()}</label>
				<FieldHint
					text={m.proton_custom_hint()}
					ariaLabel={m.ui_field_help_aria({ label: m.proton_custom_paste() })}
				/>
			</span>
			<Button size="sm" variant="ghost" disabled={busy} onclick={() => fileInputEl?.click()}>
				{m.warpscout_import_file_btn()}
			</Button>
		</div>
		<textarea
			id="proton-confs"
			class="field-textarea"
			rows={6}
			placeholder={'[Interface]\nPrivateKey = ...\nAddress = 10.2.0.2/32\n\n[Peer]\n# NL-FREE#1\nPublicKey = ...\nEndpoint = ...:51820'}
			bind:value={raw}
		></textarea>
		<div>
			<Button disabled={confs.length === 0 || busy} onclick={() => onimport(confs)}>
				{m.proton_custom_import({ count: confs.length })}
			</Button>
		</div>
	</section>
</div>

<style>
	.proton-connect {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
		gap: 1rem;
	}
	.block {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		min-width: 0;
	}
	.disclaimer {
		font-size: 0.78rem;
		color: var(--color-text-secondary);
		border-left: 3px solid var(--color-warning);
		padding-left: 0.6rem;
	}
	.disclaimer p {
		margin: 0 0 0.35rem;
	}
	.accept {
		display: flex;
		gap: 0.4rem;
		align-items: flex-start;
		font-size: 0.8rem;
	}
	.head-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
	}
	.file-hidden {
		display: none;
	}
	@media (max-width: 760px) {
		.proton-connect {
			grid-template-columns: 1fr;
		}
	}
</style>
