import { useEffect } from "react";
import { Flame } from "lucide-react";

import { useApp } from "./lib/store";
import { useFriends } from "./lib/friends";
import { Sidebar } from "./components/Sidebar";
import { FriendsButton } from "./components/FriendsButton";
import { ConsoleDialog, CrashDialog, SettingsDialog, Toasts, UpdateDialog, UpdatePill } from "./components/Dialogs";
import { ImportPackDialog, NewBuildDialog } from "./components/Packs";
import { ElyLoginDialog } from "./components/Ely";
import { PasteCodeDialog } from "./components/Share";
import { JoinDialog } from "./components/Server";
import { Button } from "./components/ui";
import { Friends } from "./screens/Friends";
import { Home } from "./screens/Home";
import { Mods } from "./screens/Mods";

export default function App() {
  const ready = useApp((s) => s.ready);
  const bootError = useApp((s) => s.bootError);
  const screen = useApp((s) => s.screen);
  const init = useApp((s) => s.init);
  const refreshHearth = useApp((s) => s.refreshHearth);

  useEffect(() => {
    init();
    useFriends.getState().init();
    // Hearth могли поставить, пока лаунчер открыт: проверяем при возврате в окно.
    window.addEventListener("focus", refreshHearth);
    return () => window.removeEventListener("focus", refreshHearth);
  }, [init, refreshHearth]);

  if (!ready) {
    return (
      <div className="h-full flex flex-col items-center justify-center gap-3 text-muted">
        <Flame size={28} className="text-accent" aria-hidden="true" />
        {bootError ? (
          <>
            <span className="text-err max-w-[420px] text-center">{bootError}</span>
            <Button onClick={init}>Повторить</Button>
          </>
        ) : (
          <span>Разжигаю…</span>
        )}
      </div>
    );
  }

  return (
    <div className="h-full flex">
      <Sidebar />
      <main className="flex-1 min-w-0 flex flex-col px-7 pt-4 pb-5">
        <div className="flex justify-end items-center gap-2 min-h-8">
          <UpdatePill />
          <FriendsButton />
        </div>
        {screen === "home" ? <Home /> : screen === "friends" ? <Friends /> : <Mods />}
      </main>
      <NewBuildDialog />
      <ImportPackDialog />
      <PasteCodeDialog />
      <JoinDialog />
      <SettingsDialog />
      <UpdateDialog />
      <CrashDialog />
      <ConsoleDialog />
      <ElyLoginDialog />
      <Toasts />
    </div>
  );
}
