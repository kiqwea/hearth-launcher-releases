// Аккаунт Ely.by: окно входа и голова скина.

import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";

import { api, errorMessage } from "../lib/api";
import { useApp } from "../lib/store";
import { Button, Dialog } from "./ui";

/** Лицо скина Ely.by (квадрат 8×8 из текстуры 64×64), без сглаживания. */
export function ElyHead({ name, size = 32 }: { name: string; size?: number }) {
  const [broken, setBroken] = useState(false);
  const url = `https://skinsystem.ely.by/skins/${encodeURIComponent(name)}.png`;
  useEffect(() => setBroken(false), [url]);
  if (broken) {
    return (
      <span style={{ width: size, height: size }} className="shrink-0 rounded-[7px] bg-chip text-soft flex items-center justify-center text-[13px] font-bold">
        {name.slice(0, 1).toUpperCase()}
      </span>
    );
  }
  return (
    <span
      role="img"
      aria-label={`Скин ${name}`}
      style={{
        width: size,
        height: size,
        backgroundImage: `url(${url})`,
        backgroundSize: `${size * 8}px auto`,
        backgroundPosition: `-${size}px -${size}px`,
        imageRendering: "pixelated",
      }}
      className="shrink-0 rounded-[7px] bg-chip"
    >
      {/* Скрытая картинка нужна, чтобы узнать, что скина нет (404). */}
      <img src={url} alt="" className="hidden" onError={() => setBroken(true)} />
    </span>
  );
}

/** «Войти через Ely.by»: логин и пароль, при двухфакторной проверке — код. */
export function ElyLoginDialog() {
  const open = useApp((s) => s.elyLoginOpen);
  const { set, toast, saveSettings } = useApp.getState();
  const [login, setLogin] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [needCode, setNeedCode] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      // Пароль не держим в памяти дольше, чем открыто окно.
      setPassword("");
      setCode("");
      setNeedCode(false);
      setError(null);
    }
  }, [open]);

  const close = () => !busy && set({ elyLoginOpen: false });

  async function submit() {
    if (!login.trim() || !password) return setError("Введите логин и пароль");
    setBusy(true);
    setError(null);
    try {
      const profile = await api.elyLogin(login, password, needCode ? code : null);
      set({ ely: profile, elyLoginOpen: false });
      saveSettings({ nick: profile.name });
      toast("info", `Вы вошли в Ely.by как ${profile.name}`);
    } catch (e) {
      const kind = e && typeof e === "object" && "kind" in e ? (e as { kind: string }).kind : "";
      if (kind === "twoFactor") {
        setNeedCode(true);
        setError(needCode ? "Неверный код, попробуйте ещё раз" : null);
      } else {
        setError(errorMessage(e));
      }
    } finally {
      setBusy(false);
    }
  }

  const field =
    "bg-bg border border-line-strong rounded-[10px] px-3 py-2.5 text-[14px] text-ink outline-none focus:border-faint";
  return (
    <Dialog
      open={open}
      onClose={close}
      title="Вход в Ely.by"
      footer={
        <>
          <Button variant="ghost" onClick={() => openUrl("https://account.ely.by/register").catch(() => {})}>
            Создать аккаунт
          </Button>
          <div className="flex-1" />
          <Button variant="ghost" onClick={close} disabled={busy}>
            Отмена
          </Button>
          <Button variant="primary" onClick={submit} disabled={busy}>
            {busy ? <Loader2 size={15} className="animate-spin" /> : null}
            Войти
          </Button>
        </>
      }
    >
      <p className="m-0 text-[13px]">
        Ник и скин из аккаунта Ely.by. Скин видно на серверах, где включён вход через Ely.by. Пароль уходит только на
        сервер Ely.by и не сохраняется.
      </p>
      <form
        className="flex flex-col gap-2.5"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <input
          aria-label="Логин или почта"
          placeholder="Логин или почта"
          autoComplete="username"
          spellCheck={false}
          value={login}
          onChange={(e) => setLogin(e.target.value)}
          className={field}
        />
        <input
          aria-label="Пароль"
          placeholder="Пароль"
          type="password"
          autoComplete="current-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          className={field}
        />
        {needCode && (
          <input
            aria-label="Код двухфакторной проверки"
            placeholder="Код из приложения (6 цифр)"
            inputMode="numeric"
            autoComplete="one-time-code"
            autoFocus
            value={code}
            onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
            className={field}
          />
        )}
        {/* Enter в поле отправляет форму. */}
        <button type="submit" hidden />
      </form>
      {needCode && !error && <span className="text-[12px] text-muted">У аккаунта включена двухфакторная проверка.</span>}
      {error && <span className="text-[13px] text-err">{error}</span>}
    </Dialog>
  );
}
