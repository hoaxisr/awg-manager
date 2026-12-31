<script lang="ts">
	import { onMount } from 'svelte';
	import { Backup, BackupState } from '$lib/components/backup';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { m } from '$lib/i18n';

	const backup = new BackupState();

	onMount(() => backup.start());
</script>

<PageContainer width="full">
	<PageHeader description={m.backup_desc()} />
	<Backup state={backup} />
</PageContainer>
