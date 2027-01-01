<!-- Подпись у версии на «Обзоре»: есть обновление, обновлений нет; без итога проверки — ничего. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';

	const u = $derived($coreUpdate.data);
</script>

{#if u?.latest}
	<a class="kv-link" href={UPDATES_HREF}>{m.update_note_available()}</a>
{:else if u && u.checkedAt !== undefined && !u.checkError && !u.absent}
	<span class="kv-muted">{m.update_none()}</span>
{/if}
