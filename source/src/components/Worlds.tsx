// Копии миров (по кнопке) и обновление модпака.

import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2, RotateCcw, Trash2 } from "lucide-react";

import { api, errorMessage, isCancelled, plural } from "../lib/api";
import type { Instance, PackUpdate, WorldBackup } from "../lib/api";
import { useApp, withPackProgress } from "../lib/store";
import { PackProgressView } from "./Packs";
import { Button, Checkbox, Dialog } from "./ui";

function formatSize(bytes: number) {
  const mb = bytes / 1_048_576;
  if (mb >= 1024) return `${(mb / 1024).toFixed(1).replace(".", ",")} ГБ`;
  return `${mb < 10 ? mb.toFixed(1).replace(".", ",") : Math.round(mb)} МБ`;
}

function formatDate(seconds: number) {
  return new Date(seconds * 1000).toLocaleString("ru-RU", {
    day: "numeric",
    month: "long",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** Сохраняет копию миров и сообщает об этом. `false`, если не вышло. */
async function saveBackup(inst: Instance): Promise<boolean> {
  const { toast } = useApp.getState();
  try {
    const b = await api.backupWorlds(inst.id);
    toast("info", `Копия миров сохранена (${formatSize(b.size)})`);
    return true;
  } catch (e) {
    toast("error", errorMessage(e));
    return false;
  }
}

/** «Копии миров»: сохранить сейчас, восстановить, удалить. Сами копии не делаются. */
export function WorldsDialog({ inst, open, onClose }: { inst: Instance; open: boolean; onClose: () => void }) {
  const running = useApp((s) => s.running);
  const launching = useApp((s) => s.launching);
  const { toast } = useApp.getState();
  const [list, setList] = useState<WorldBackup[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState<{ kind: "restore" | "delete"; backup: WorldBackup } | null>(null);

  /** Чьи копии на экране: ответ для прошлой сборки пропускаем. */
  const shown = useRef(inst.id);
  shown.current = inst.id;

  const refresh = useCallback(() => {
    api
      .listBackups(inst.id)
      .then((l) => shown.current === inst.id && setList(l))
      .catch((e) => toast("error", errorMessage(e)));
  }, [inst.id, toast]);

  useEffect(() => {
    setList(null);
    setConfirm(null);
    if (open) refresh();
  }, [open, refresh]);

  const isRunning = running === inst.id || launching;

  async function create() {
    setBusy(true);
    if (await saveBackup(inst)) refresh();
    setBusy(false);
  }

  async function apply() {
    if (!confirm) return;
    const { kind, backup } = confirm;
    setConfirm(null);
    setBusy(true);
    try {
      if (kind === "restore") {
        await api.restoreBackup(inst.id, backup.file);
        toast("info", "Миры восстановлены. Прежние лежат в корзине");
      } else {
        await api.deleteBackup(inst.id, backup.file);
        toast("info", "Копия перемещена в корзину");
      }
      refresh();
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <Dialog
        open={open && !confirm}
        onClose={() => !busy && onClose()}
        title="Копии миров"
        footer={
          <>
            <Button variant="ghost" onClick={onClose} disabled={busy}>
              Закрыть
            </Button>
            <Button variant="primary" onClick={create} disabled={busy || isRunning}>
              {busy ? <Loader2 size={15} className="animate-spin" /> : null}
              Сохранить копию
            </Button>
          </>
        }
      >
        <p className="m-0 text-[13px]">
          Копия всех миров сборки «{inst.name}». Сами копии не делаются, чтобы не занимать место: сохраните перед
          рискованными изменениями.
        </p>
        {isRunning && <span className="text-[12px] text-accent-text">Пока игра запущена, копию не сделать: закройте её.</span>}
        <div className="flex flex-col">
          {list === null && <span className="text-[13px] text-muted py-2">Загружаю…</span>}
          {list?.length === 0 && <span className="text-[13px] text-muted py-2">Копий пока нет.</span>}
          {list?.map((b) => (
            <div key={b.file} className="flex items-center gap-3 py-2 border-t border-line-soft first:border-t-0">
              <span className="flex-1 min-w-0 flex flex-col">
                <span className="text-[13px] font-semibold text-ink">{formatDate(b.createdAt)}</span>
                <span className="text-[12px] text-muted">
                  {b.worlds} {plural(b.worlds, "мир", "мира", "миров")} · {formatSize(b.size)}
                </span>
              </span>
              <Button
                onClick={() => setConfirm({ kind: "restore", backup: b })}
                disabled={busy || isRunning}
                className="!py-1.5 !text-[13px]"
              >
                <RotateCcw size={14} aria-hidden="true" /> Восстановить
              </Button>
              <button
                type="button"
                aria-label="Удалить копию"
                onClick={() => setConfirm({ kind: "delete", backup: b })}
                disabled={busy}
                className="size-8 flex items-center justify-center rounded-lg text-faint hover:text-err hover:bg-err-bg disabled:opacity-60"
              >
                <Trash2 size={15} />
              </button>
            </div>
          ))}
        </div>
      </Dialog>
      <Dialog
        open={!!confirm}
        onClose={() => setConfirm(null)}
        title={confirm?.kind === "restore" ? "Восстановить миры?" : "Удалить копию?"}
        footer={
          <>
            <Button variant="ghost" onClick={() => setConfirm(null)}>
              Отмена
            </Button>
            <Button variant="primary" onClick={apply}>
              {confirm?.kind === "restore" ? "Восстановить" : "Удалить"}
            </Button>
          </>
        }
      >
        <p className="m-0">
          {confirm?.kind === "restore"
            ? `Миры сборки заменятся мирами из копии от ${confirm ? formatDate(confirm.backup.createdAt) : ""}. Текущие миры не пропадут: они уйдут в корзину.`
            : "Копия переместится в корзину."}
        </p>
      </Dialog>
    </>
  );
}

/** Плашка «Вышло обновление модпака» и окно обновления. */
export function PackUpdateBanner({ inst }: { inst: Instance }) {
  const running = useApp((s) => s.running);
  const { toast, set } = useApp.getState();
  const [update, setUpdate] = useState<PackUpdate | null>(null);
  const [open, setOpen] = useState(false);
  const [backup, setBackup] = useState(false);
  const [updating, setUpdating] = useState(false);
  /** Идёт копирование миров: отменять ещё нечего, прогресс модпака не показываем. */
  const [saving, setSaving] = useState(false);

  // Проверяем тихо: без сети просто не покажем плашку.
  useEffect(() => {
    setUpdate(null);
    if (!inst.modpackProject) return;
    let alive = true;
    api
      .modpackUpdate(inst.id)
      .then((u) => alive && setUpdate(u))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [inst.id, inst.modpackProject, inst.modpackVersion]);

  if (!update) return null;

  async function run() {
    setUpdating(true);
    try {
      if (backup) {
        setSaving(true);
        const ok = await saveBackup(inst).finally(() => setSaving(false));
        if (!ok) return;
      }
      const saved = await withPackProgress(() => api.updateModpack(inst.id));
      set({ instances: useApp.getState().instances.map((i) => (i.id === saved.id ? saved : i)) });
      toast("info", `«${inst.modpack}» обновлён до ${saved.modpackVersionName ?? update?.version}`);
      setOpen(false);
      setUpdate(null);
    } catch (e) {
      if (isCancelled(e)) toast("info", "Обновление отменено, сборка осталась прежней");
      else toast("error", errorMessage(e));
    } finally {
      setUpdating(false);
    }
  }

  return (
    <>
      <div className="flex items-center gap-3 bg-accent-soft border border-[#3a2a1a] rounded-[12px] px-3.5 py-2.5 text-[13px] text-accent-text">
        <span className="flex-1">Вышло обновление модпака: {update.version}</span>
        <Button onClick={() => setOpen(true)} disabled={running === inst.id} className="!py-1 !text-[13px]">
          Обновить
        </Button>
      </div>
      <Dialog
        open={open}
        onClose={() => !updating && setOpen(false)}
        title={`Обновить «${inst.modpack}»?`}
        footer={
          <>
            <Button variant="ghost" onClick={() => setOpen(false)} disabled={updating}>
              Позже
            </Button>
            <Button variant="primary" onClick={run} disabled={updating}>
              {updating ? <Loader2 size={15} className="animate-spin" /> : null}
              Обновить
            </Button>
          </>
        }
      >
        <p className="m-0">
          {inst.modpackVersionName ? `${inst.modpackVersionName} → ` : ""}
          {update.version}. Моды и их настройки обновятся до новой версии модпака. Миры, ваши настройки игры, список
          серверов и моды, которые вы добавили сами, останутся.
        </p>
        {update.gameVersion && (
          <p className="m-0 text-accent-text">
            Игра обновится с {inst.gameVersion} до {update.gameVersion}. Вернуть миры в старую версию потом не выйдет:
            лучше сохранить копию.
          </p>
        )}
        <Checkbox label="Сначала сохранить копию миров" checked={backup} onChange={setBackup} />
        {saving && (
          <span className="flex items-center gap-2 text-[13px] text-muted">
            <Loader2 size={15} className="animate-spin" /> Сохраняю копию миров…
          </span>
        )}
        {updating && !saving && <PackProgressView />}
      </Dialog>
    </>
  );
}
