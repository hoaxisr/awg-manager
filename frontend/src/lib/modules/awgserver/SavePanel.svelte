<!-- Низ страницы: «Сохранить», согласие на новые файлы клиентам и вопрос при уходе. -->
<script lang="ts">
	import { ConfirmModal, LeaveGuard, SaveBar } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { ServerDraft } from './draft.svelte';
	import type { ServerView } from './types';

	let { server, draft }: { server: ServerView; draft: ServerDraft } = $props();
</script>

<SaveBar
	dirty={draft.dirty}
	saving={draft.saving.busy}
	disabled={!draft.ready}
	onsave={() => void draft.save(server)}
	oncancel={() => draft.cancel()}
>
	{#if draft.saving.error}
		<Plate tone="error" role="alert">{failureText(m.m_awgserver_settings_failed(), draft.saving.error)}</Plate>
	{/if}
</SaveBar>

<ConfirmModal
	open={draft.confirm !== null}
	title={m.m_awgserver_reissue_title()}
	message={m.m_awgserver_reissue_text({ count: draft.confirm?.peers ?? 0 })}
	confirmLabel={m.common_save()}
	onConfirm={() => void draft.agree()}
	onClose={() => (draft.confirm = null)}
/>

<LeaveGuard
	dirty={draft.dirty}
	text={m.editor_discard_message()}
	cancelLabel={m.routing_page_stay()}
	ondiscard={() => draft.cancel()}
/>
