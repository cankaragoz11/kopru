import { useCallback, useEffect, useState } from 'react';
import { CloudArrowDown, FolderOpen } from '@phosphor-icons/react';
import { listen } from '@tauri-apps/api/event';
import { api, type BackupInfo, type Device } from '../lib/api';
import { dateTime } from '../lib/format';
import { errorText } from '../i18n';
import { useStore, useT } from '../store';
import { Toggle } from './kit';

/** Photo backup for one phone: on/off, what it covers, and "now". */
export function BackupBar({ device }: { device: Device }) {
  const t = useT();
  const lang = useStore((s) => s.lang);
  const toast = useStore((s) => s.toast);
  const serial = device.serial;
  const transfer = useStore((s) => Object.values(s.transfers).find((x) => x.kind === 'backup' && x.serial === serial && x.state === 'running'));
  const [info, setInfo] = useState<BackupInfo | null>(null);
  const [checking, setChecking] = useState(false);

  const load = useCallback(async () => {
    try {
      setInfo(await api.backupInfo(serial));
    } catch {
      setInfo(null); // the phone is not ready yet
    }
  }, [serial]);

  useEffect(() => {
    if (device.ready) void load();
    const un = listen<string>('backup', (e) => {
      if (e.payload === serial) void load();
    });
    return () => void un.then((f) => f());
  }, [device.ready, serial, load]);

  if (!info) return null;

  const set = async (on: boolean, apps: boolean) => {
    try {
      setInfo(await api.backupSet(serial, on, apps));
    } catch (e) {
      toast('error', errorText(t, e));
    }
  };
  const now = async () => {
    setChecking(true);
    try {
      const n = await api.backupRun(serial);
      toast('ok', n ? t('backup.found', { n }) : t('backup.nothing'));
    } catch (e) {
      toast('error', errorText(t, e));
    } finally {
      setChecking(false);
    }
  };

  const status = transfer
    ? t('backup.running', { done: transfer.filesDone, total: transfer.files })
    : info.last
      ? t('backup.status', { n: info.copied.toLocaleString(lang), at: dateTime(info.last, lang) })
      : t('backup.hint');

  return (
    <div className="backup-bar">
      <CloudArrowDown size={22} weight="duotone" className="backup-ico" />
      <div className="set-text">
        <div className="set-title">{t('backup.title')}</div>
        <div className="set-hint">{status}</div>
        {info.on && (
          <label className="backup-apps">
            <input type="checkbox" checked={info.apps} onChange={(e) => void set(true, e.target.checked)} />
            {t('backup.apps')}
          </label>
        )}
      </div>
      {info.copied > 0 && (
        <button className="icon-btn" title={info.folder} aria-label={t('backup.folder')} onClick={() => void api.openPath(info.folder).catch((e) => toast('error', errorText(t, e)))}>
          <FolderOpen size={18} />
        </button>
      )}
      <button className="btn sm" disabled={checking || !!transfer} onClick={() => void now()}>
        {checking && <div className="spinner" style={{ width: 14, height: 14 }} />}
        {t('backup.now')}
      </button>
      <Toggle on={info.on} onChange={(v) => void set(v, info.apps)} label={t('backup.title')} />
    </div>
  );
}
