<!-- «Пропускать серверы»: города, через которые WARP не подключать. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { X } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, IconButton, Input, SideDrawer } from '$lib/components/ui';
	import { skipLabel } from './places';

	interface Props {
		open: boolean;
		codes: string[];
		locale: string;
		saving: boolean;
		onsave: (codes: string[]) => void;
		onclose: () => void;
	}

	let { open, codes, locale, saving, onsave, onclose }: Props = $props();

	const QUICK = ['DME', 'LED', 'KJA', 'OVB', 'SVX'];

	// Правится копия, снятая при открытии: перечитывание настроек ввод не затирает.
	let initial = $state.raw<string[]>([]);
	let draft = $state.raw<string[]>([]);
	let code = $state('');
	let invalid = $state(false);
	let asking = $state(false);

	const shown = $derived(open);
	$effect.pre(() => {
		if (!shown) return;
		untrack(() => {
			initial = draft = [...codes];
			code = '';
			invalid = asking = false;
		});
	});

	const dirty = $derived(code.trim() !== '' || draft.join() !== initial.join());
	const quick = $derived(QUICK.filter((c) => !draft.includes(c)));

	function add(next: string): void {
		if (!draft.includes(next)) draft = [...draft, next];
	}

	/** Введённый код — в список; `false` — это не код. */
	function addTyped(): boolean {
		const next = code.trim().toUpperCase();
		if (next === '') return true;
		invalid = !/^[A-Z]{3}$/.test(next);
		if (invalid) return false;
		add(next);
		code = '';
		return true;
	}

	function save(): void {
		if (addTyped()) onsave(draft);
	}

	function requestClose(): void {
		if (saving || asking) return;
		if (dirty) asking = true;
		else onclose();
	}
</script>

<SideDrawer {open} title={m.m_freevpn_skip()} onClose={requestClose}>
	<div class="editor">
		<p class="kv-muted">{m.m_freevpn_skip_desc()}</p>
		{#if draft.length > 0}
			<ul>
				{#each draft as c (c)}
					<li>
						{skipLabel([c], locale)}
						<IconButton
							ariaLabel={m.m_freevpn_skip_remove({ server: skipLabel([c], locale) })}
							disabled={saving}
							onclick={() => (draft = draft.filter((x) => x !== c))}
						>
							<X size={14} aria-hidden="true" />
						</IconButton>
					</li>
				{/each}
			</ul>
		{:else}
			<p>{m.m_freevpn_skip_none()}</p>
		{/if}
		{#if quick.length > 0}
			<div class="kv-links">
				{#each quick as c (c)}
					<button type="button" class="kv-link" disabled={saving} onclick={() => add(c)}>+ {skipLabel([c], locale)}</button>
				{/each}
			</div>
		{/if}
		<form
			onsubmit={(e) => {
				e.preventDefault();
				addTyped();
			}}
		>
			<Input
				bind:value={code}
				label={m.m_freevpn_skip_code()}
				hint={m.m_freevpn_skip_code_hint()}
				error={invalid ? m.m_freevpn_skip_code_invalid() : undefined}
				disabled={saving}
				spellcheck={false}
				autocomplete="off"
				maxlength={8}
				fullWidth
				oninput={() => (invalid = false)}
			/>
			<Button type="submit" size="md" disabled={saving || code.trim() === ''}>{m.common_add()}</Button>
		</form>
	</div>
	{#snippet footer()}
		<div class="kv-actions footer">
			<Button variant="primary" size="md" loading={saving} onclick={save}>{m.common_save()}</Button>
			<Button size="md" disabled={saving} onclick={requestClose}>{m.common_cancel()}</Button>
		</div>
	{/snippet}
</SideDrawer>

<ConfirmModal
	open={open && asking}
	title={m.editor_discard_title()}
	message={m.editor_discard_message()}
	confirmLabel={m.editor_discard_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={onclose}
	onClose={() => (asking = false)}
/>

<style>
	.editor {
		display: flex;
		flex-direction: column;
		gap: 14px;
		font-size: 14px;
	}
	p {
		margin: 0;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 4px 0;
		border-bottom: 1px solid var(--color-border);
	}
	/* Подвал шторки прижимает кнопки вправо, а здесь они слева. */
	.footer {
		flex: 1;
		margin-top: 0;
	}
	form {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 10px;
	}
</style>
