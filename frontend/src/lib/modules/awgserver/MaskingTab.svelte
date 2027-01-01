<!-- Закладка «Маскировка»: параметры AWG — тем же редактором, что у туннеля. Режим только показан. -->
<script lang="ts">
	import { ASCEditor } from '$lib/components/asc';
	import { Button, KvRow } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { ServerDraft } from './draft.svelte';
	import { modeName } from './serverState';
	import type { ServerMode } from './types';

	let { mode, draft }: { mode: ServerMode; draft: ServerDraft } = $props();
</script>

<div inert={draft.saving.busy || draft.generating.busy}>
	<div class="kv-section">
		<KvRow label={m.m_awgserver_mode()} value={modeName(mode)} />
		<p class="kv-desc">{m.m_awgserver_mode_fixed()}</p>
		<Button size="md" loading={draft.generating.busy} onclick={() => void draft.generate()}>{m.m_awgserver_generate()}</Button>
		{#if draft.generating.error}
			<Plate tone="error" role="alert">{failureText(m.m_awgserver_generate_failed(), draft.generating.error)}</Plate>
		{/if}
	</div>
	<ASCEditor bind:params={draft.form!} extended forServer awg3={mode === '3.1'} />
</div>
