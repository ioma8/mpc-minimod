"""Small desktop frontend for the stock firmware converter."""

from __future__ import annotations

import signal
import subprocess
import sys
import time
import tkinter as tk
from collections import deque
from contextlib import suppress
from itertools import count
from pathlib import Path
from queue import Empty, Queue
from threading import Thread
from tkinter import filedialog, messagebox, ttk

IDLE_MESSAGE = "Exports are saved beside the project."


def output_folder(project: Path) -> Path:
    base = project.with_name(f"{project.stem}-stems")
    if not base.exists() and not base.is_symlink():
        return base
    for number in count(2):
        candidate = base.with_name(f"{base.name}-{number}")
        if not candidate.exists() and not candidate.is_symlink():
            return candidate


def output_project(output: Path, project: Path) -> Path:
    base = output / f"{project.stem}.band"
    if not base.exists() and not base.is_symlink():
        return base
    for number in count(2):
        candidate = output / f"{project.stem}-{number}.band"
        if not candidate.exists() and not candidate.is_symlink():
            return candidate


def watch_render(process: subprocess.Popen[str], events: Queue[tuple[str, str]]) -> None:
    tail: deque[str] = deque(maxlen=6)
    assert process.stderr is not None
    with process.stderr:
        for line in process.stderr:
            line = line.strip()
            if line.startswith("firmware render:"):
                tail.clear()
            if line:
                tail.append(line)
            if line.startswith("Preparing stock firmware runtime"):
                events.put(("progress", "Preparing the firmware runtime…"))
            elif line.startswith("Starting a disposable stock firmware"):
                events.put(("progress", "Starting stock firmware…"))
            elif line.startswith("Rendering "):
                step = line.removesuffix(" on stock firmware")
                events.put(("progress", f"{step}…"))
    code = process.wait()
    if code == 0:
        events.put(("complete", ""))
    else:
        events.put(("failed", "\n".join(tail) or f"Converter exited with status {code}."))


class Window:
    def __init__(self, root: tk.Tk) -> None:
        self.root = root
        self.updater = tk.StringVar()
        self.project = tk.StringVar()
        self.status = tk.StringVar(value=IDLE_MESSAGE)
        self.events: Queue[tuple[str, str]] = Queue()
        self.process: subprocess.Popen[str] | None = None
        self.creating_project = False
        self.render_stage: str | None = None
        self.render_stage_since = 0.0
        self.last_elapsed_update = 0
        self.output: Path | None = None
        self.closing = False
        self.pick_controls: list[ttk.Widget] = []

        root.title("MPC Sample Stem Converter")
        root.resizable(True, False)
        root.protocol("WM_DELETE_WINDOW", self.close)
        panel = ttk.Frame(root, padding=22)
        panel.pack(fill="both", expand=True)
        panel.columnconfigure(0, weight=1)

        self.file_row(panel, 0, "Firmware 1.4.0.8 updater", self.updater,
                      (("MPC Sample updater", "*.zip *.app"),))
        self.file_row(panel, 2, "MPC Sample project", self.project,
                      (("MPC Sample project", "*.xpj"),))

        ttk.Separator(panel).grid(row=4, columnspan=2, sticky="ew", pady=(17, 12))
        actions = ttk.Frame(panel)
        actions.grid(row=5, columnspan=2, sticky="ew")
        self.render_button = ttk.Button(actions, text="Render stems", command=self.start)
        self.render_button.pack(side="left")
        self.open_button = ttk.Button(actions, text="Open output folder", command=self.open_stems)
        self.open_button.pack(side="left", padx=(8, 0))
        self.open_button.state(["disabled"])
        self.garageband_button = ttk.Button(
            actions, text="Create GarageBand project", command=self.create_project,
        )
        self.garageband_button.pack(side="left", padx=(8, 0))
        self.garageband_button.state(["disabled"])

        ttk.Label(panel, textvariable=self.status, wraplength=430).grid(
            row=6, columnspan=2, sticky="w", pady=(10, 0),
        )
        self.progress = ttk.Progressbar(panel, mode="indeterminate")
        self.progress.grid(row=7, columnspan=2, sticky="ew", pady=(7, 0))
        panel.rowconfigure(7, minsize=self.progress.winfo_reqheight() + 7)
        self.progress.grid_remove()

        for value in (self.updater, self.project):
            value.trace_add("write", self.selection_changed)
        self.refresh_button()
        root.update_idletasks()
        minimum_width = max(480, root.winfo_reqwidth())
        root.minsize(minimum_width, root.winfo_reqheight())
        root.geometry(f"{max(610, minimum_width)}x{root.winfo_reqheight()}")
        self.pick_controls[0].focus_set()

    def file_row(self, panel, row, label, value, filetypes) -> None:
        ttk.Label(panel, text=label).grid(row=row, columnspan=2, sticky="w", pady=(0, 4))
        field = ttk.Entry(panel, textvariable=value, width=48)
        field.grid(row=row + 1, column=0, sticky="ew", pady=(0, 10))
        picker = ttk.Button(
            panel, text="Choose…",
            command=lambda: self.choose(value, label, filetypes),
        )
        picker.grid(row=row + 1, column=1, padx=(8, 0), pady=(0, 10))
        self.pick_controls.extend((field, picker))

    def choose(self, value, label, filetypes) -> None:
        current = Path(value.get()).expanduser()
        directory = current.parent if value.get() and current.parent.is_dir() else Path.home()
        selected = filedialog.askopenfilename(
            parent=self.root, title=f"Choose {label}", initialdir=directory,
            filetypes=(*filetypes, ("All files", "*")),
        )
        if selected:
            value.set(selected)

    def selection_changed(self, *_args) -> None:
        self.output = None
        self.open_button.state(["disabled"])
        self.garageband_button.state(["disabled"])
        self.status.set(IDLE_MESSAGE)
        self.refresh_button()

    def refresh_button(self) -> None:
        ready = bool(self.updater.get().strip() and self.project.get().strip())
        idle = self.process is None and not self.creating_project
        self.render_button.state(["!disabled" if ready and idle else "disabled"])

    def start(self) -> None:
        if self.process is not None or self.creating_project:
            return
        updater = Path(self.updater.get().strip()).expanduser()
        project = Path(self.project.get().strip()).expanduser()
        if not (updater.is_file() and updater.suffix.lower() == ".zip" or
                updater.is_dir() and updater.suffix.lower() == ".app"):
            self.status.set("Choose the firmware updater ZIP or .app.")
            return
        if not project.is_file() or project.suffix.lower() != ".xpj":
            self.status.set("Choose an existing .xpj project.")
            return

        output = output_folder(project.absolute())
        command = [
            sys.executable, "-m", "mpc2stems.cli", "convert", str(project.absolute()),
            "--firmware-updater", str(updater.absolute()), "--out", str(output),
        ]
        try:
            self.process = subprocess.Popen(
                command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                text=True, errors="replace", start_new_session=True,
            )
        except OSError as exc:
            self.status.set("Could not start the converter.")
            messagebox.showerror("Could not start the converter", str(exc), parent=self.root)
            return
        self.output = output
        self.status.set("Starting stem separation…")
        self.open_button.state(["disabled"])
        self.garageband_button.state(["disabled"])
        self.refresh_button()
        for widget in self.pick_controls:
            widget.state(["readonly" if isinstance(widget, ttk.Entry) else "disabled"])
        self.progress.grid()
        self.progress.start(12)
        Thread(target=watch_render, args=(self.process, self.events), daemon=True).start()
        self.root.after(70, self.poll)

    def poll(self) -> None:
        try:
            while True:
                event, message = self.events.get_nowait()
                if event == "progress":
                    if not self.closing:
                        self.status.set(message)
                        self.render_stage = message if message.startswith("Rendering ") else None
                        self.render_stage_since = time.monotonic()
                        self.last_elapsed_update = 0
                elif event == "project-complete":
                    self.finish_project(message, None)
                    return
                elif event == "project-failed":
                    self.finish_project("", message)
                    return
                else:
                    self.finish(event, message)
                    return
        except Empty:
            self.update_render_elapsed()
            self.root.after(70, self.poll)

    def update_render_elapsed(self) -> None:
        if self.closing or self.render_stage is None:
            return
        elapsed = int(time.monotonic() - self.render_stage_since)
        if elapsed < 5 or elapsed - self.last_elapsed_update < 5:
            return
        self.last_elapsed_update = elapsed
        duration = f"{elapsed}s" if elapsed < 60 else f"{elapsed // 60}m {elapsed % 60:02d}s"
        self.status.set(f"{self.render_stage} ({duration} elapsed)")

    def finish(self, event: str, message: str) -> None:
        self.process = None
        self.render_stage = None
        self.progress.stop()
        self.progress.grid_remove()
        if self.closing:
            self.root.destroy()
            return
        for widget in self.pick_controls:
            widget.state(["!disabled", "!readonly"])
        self.refresh_button()
        if event == "complete":
            self.status.set("Stem separation complete.")
            self.open_button.state(["!disabled"])
            self.garageband_button.state(["!disabled"])
        else:
            self.output = None
            self.status.set("Stem separation failed.")
            messagebox.showerror("Stem separation failed", message, parent=self.root)

    def create_project(self) -> None:
        if self.output is None or self.process is not None or self.creating_project:
            return
        source = self.output / "stems"
        project = Path(self.project.get().strip()).expanduser()
        destination = output_project(self.output, project)
        self.creating_project = True
        self.garageband_button.state(["disabled"])
        self.render_button.state(["disabled"])
        self.status.set("Creating the GarageBand project…")
        for widget in self.pick_controls:
            widget.state(["readonly" if isinstance(widget, ttk.Entry) else "disabled"])
        self.progress.grid()
        self.progress.start(12)

        def build() -> None:
            try:
                from .garageband import create_garageband_project

                result = create_garageband_project(source, project.stem, destination)
            except Exception as exc:
                self.events.put(("project-failed", str(exc)))
            else:
                self.events.put(("project-complete", str(result)))

        Thread(target=build, daemon=True).start()
        self.root.after(70, self.poll)

    def finish_project(self, path: str, error: str | None) -> None:
        self.creating_project = False
        self.progress.stop()
        self.progress.grid_remove()
        if self.closing:
            self.root.destroy()
            return
        for widget in self.pick_controls:
            widget.state(["!disabled", "!readonly"])
        self.refresh_button()
        self.garageband_button.state(["!disabled"])
        if error is not None:
            self.status.set("GarageBand project creation failed.")
            messagebox.showerror("Could not create GarageBand project", error or "Unknown error.", parent=self.root)
        else:
            self.status.set(f"GarageBand project created: {Path(path).name}")

    def open_stems(self) -> None:
        if self.output is None:
            return
        opener = "open" if sys.platform == "darwin" else "xdg-open"
        try:
            subprocess.Popen([opener, str(self.output)])
        except OSError as exc:
            messagebox.showerror("Could not open the output folder", str(exc), parent=self.root)

    def close(self) -> None:
        if self.process is None and not self.creating_project:
            self.root.destroy()
        elif self.creating_project:
            if not self.closing and messagebox.askyesno(
                "Project creation is in progress",
                "Close after the GarageBand project finishes?",
                parent=self.root,
            ):
                if not self.creating_project:
                    self.root.destroy()
                    return
                self.closing = True
                self.status.set("Finishing GarageBand project…")
        elif not self.closing and messagebox.askyesno(
            "Cancel stem separation?",
            "The converter is still rendering. Cancel and close the window?",
            parent=self.root,
        ):
            # askyesno runs a nested Tk loop, so rendering can finish while it is open.
            if self.process is None:
                self.root.destroy()
                return
            self.closing = True
            self.status.set("Canceling stem separation…")
            with suppress(ProcessLookupError):
                self.process.send_signal(signal.SIGINT)


def main() -> int:
    try:
        root = tk.Tk()
    except tk.TclError as exc:
        raise SystemExit(f"cannot open the desktop window: {exc}") from exc
    Window(root)
    root.mainloop()
    return 0
