// Без лишнего окна консоли в релизной сборке на Windows. НЕ УДАЛЯТЬ.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    hearth_launcher_lib::run()
}
