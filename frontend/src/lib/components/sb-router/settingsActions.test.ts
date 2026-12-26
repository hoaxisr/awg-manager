import { describe, it, expect, vi, beforeEach } from 'vitest';
import type { SingboxRouterSettings } from '$lib/types';

vi.mock('$lib/api/client', () => ({
  api: {
    singboxRouterGetSettings: vi.fn(),
    singboxRouterPutSettings: vi.fn(),
  },
}));

vi.mock('$lib/stores/singboxRouter', () => ({
  singboxRouter: {
    loadAll: vi.fn(async () => {}),
  },
}));

import { api } from '$lib/api/client';
import { singboxRouter } from '$lib/stores/singboxRouter';
import { BYPASS_PRESETS, mergeAndSaveSettings, withSettingsLock } from './settingsActions';

const baseSettings: SingboxRouterSettings = {
  enabled: true,
  policyName: 'awgm-router',
  snifferEnabled: false,
  wanAutoDetect: true,
};

function mockCurrent(settings: SingboxRouterSettings): void {
  (api.singboxRouterGetSettings as ReturnType<typeof vi.fn>).mockResolvedValue(settings);
}

describe('settingsActions', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockCurrent(baseSettings);
  });

  it('BYPASS_PRESETS has 4 entries with correct ids', () => {
    expect(BYPASS_PRESETS).toHaveLength(4);
    const ids = BYPASS_PRESETS.map((p) => p.id).sort();
    expect(ids).toEqual(['keendns', 'l2tp', 'netbios-smb', 'ntp']);
    for (const p of BYPASS_PRESETS) {
      expect(p.label).toBeTruthy();
      expect(p.desc).toBeTruthy();
    }
  });

  it('mergeAndSaveSettings: merges patch over FRESH settings from the API', async () => {
    await mergeAndSaveSettings({ snifferEnabled: true });
    expect(api.singboxRouterGetSettings).toHaveBeenCalled();
    expect(api.singboxRouterPutSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        enabled: true,
        policyName: 'awgm-router',
        snifferEnabled: true,
        wanAutoDetect: true,
      }),
    );
    expect(singboxRouter.loadAll).toHaveBeenCalled();
  });

  // Регрессия #487/#494-ревью: поля, изменённые ВНЕ settings-форм (бэкенд пишет
  // fakeipRealServer при правке адреса DNS-сервера «real»), не должны
  // откатываться эхом устаревшего стора — база merge берётся свежим GET'ом.
  it('mergeAndSaveSettings: carries server-side field changes (fakeipRealServer)', async () => {
    mockCurrent({ ...baseSettings, fakeipRealServer: '9.9.9.9' });
    await mergeAndSaveSettings({ snifferEnabled: true });
    expect(api.singboxRouterPutSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        fakeipRealServer: '9.9.9.9',
        snifferEnabled: true,
      }),
    );
  });

  it('mergeAndSaveSettings: patch overrides existing field', async () => {
    mockCurrent({ ...baseSettings, wanInterface: '' });
    await mergeAndSaveSettings({ wanAutoDetect: false, wanInterface: 'ppp0' });
    expect(api.singboxRouterPutSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        wanAutoDetect: false,
        wanInterface: 'ppp0',
      }),
    );
  });

  it('mergeAndSaveSettings: bypass presets array', async () => {
    await mergeAndSaveSettings({ bypassPresets: ['l2tp', 'ntp'] });
    expect(api.singboxRouterPutSettings).toHaveBeenCalledWith(
      expect.objectContaining({ bypassPresets: ['l2tp', 'ntp'] }),
    );
  });

  it('mergeAndSaveSettings: re-throws PUT error', async () => {
    (api.singboxRouterPutSettings as ReturnType<typeof vi.fn>).mockRejectedValueOnce(new Error('boom'));
    await expect(mergeAndSaveSettings({ snifferEnabled: true })).rejects.toThrow('boom');
  });

  it('mergeAndSaveSettings: re-throws GET error without attempting PUT', async () => {
    (api.singboxRouterGetSettings as ReturnType<typeof vi.fn>).mockRejectedValueOnce(new Error('offline'));
    await expect(mergeAndSaveSettings({ snifferEnabled: true })).rejects.toThrow('offline');
    expect(api.singboxRouterPutSettings).not.toHaveBeenCalled();
  });

  // Настройки пишутся целиком: второе сохранение, прочитавшее их до записи
  // первого, вернуло бы его поле обратно.
  it('mergeAndSaveSettings: одновременные сохранения не затирают друг друга', async () => {
    let stored = baseSettings;
    vi.mocked(api.singboxRouterGetSettings).mockImplementation(async () => stored);
    vi.mocked(api.singboxRouterPutSettings).mockImplementation(async (next) => {
      stored = next;
    });
    await Promise.all([mergeAndSaveSettings({ snifferEnabled: true }), mergeAndSaveSettings({ policyName: 'p2' })]);
    expect(stored).toEqual({ ...baseSettings, snifferEnabled: true, policyName: 'p2' });
  });

  it('withSettingsLock: своя запись настроек стоит в той же очереди', async () => {
    let stored = baseSettings;
    vi.mocked(api.singboxRouterGetSettings).mockImplementation(async () => stored);
    vi.mocked(api.singboxRouterPutSettings).mockImplementation(async (next) => {
      stored = next;
    });
    await Promise.all([
      mergeAndSaveSettings({ snifferEnabled: true }),
      withSettingsLock(async () => {
        const s = await api.singboxRouterGetSettings();
        await api.singboxRouterPutSettings({ ...s, ingressInterfaces: ['iface:br0'] });
      }),
    ]);
    expect(stored).toEqual({ ...baseSettings, snifferEnabled: true, ingressInterfaces: ['iface:br0'] });
  });

  it('mergeAndSaveSettings: отказ одного не останавливает следующее', async () => {
    vi.mocked(api.singboxRouterPutSettings).mockReset().mockRejectedValueOnce(new Error('boom'));
    const [first, second] = await Promise.allSettled([
      mergeAndSaveSettings({ snifferEnabled: true }),
      mergeAndSaveSettings({ policyName: 'p2' }),
    ]);
    expect([first.status, second.status]).toEqual(['rejected', 'fulfilled']);
    expect(api.singboxRouterPutSettings).toHaveBeenLastCalledWith({ ...baseSettings, policyName: 'p2' });
  });

  it('mergeAndSaveSettings: empty patch → put with current', async () => {
    await mergeAndSaveSettings({});
    expect(api.singboxRouterPutSettings).toHaveBeenCalledWith(
      expect.objectContaining({ enabled: true }),
    );
  });
});
