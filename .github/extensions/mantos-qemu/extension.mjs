import { joinSession } from "@microsoft/copilot-sdk/extension";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

const DEFAULT_HOST = "127.0.0.1";
const DEFAULT_PORT = 4445;
const DEFAULT_TIMEOUT_MS = 5000;
const SERIAL_LOGS = new Set(["serial.log", "serial64.log", "qemu64.log", "qemu-case.log"]);
const CONTROL_COMMANDS = {
    reset: "system_reset",
    pause: "stop",
    resume: "cont",
};
const MOUSE_BUTTONS = { left: 1, middle: 2, right: 4 };
const CHARACTER_KEYS = {
    " ": "spc",
    "\n": "ret",
    "\t": "tab",
    "\b": "bspace",
    "-": "minus",
    "_": "shift-minus",
    "=": "equal",
    "+": "shift-equal",
    "/": "slash",
    "?": "shift-slash",
    ".": "dot",
    ">": "shift-dot",
    ",": "comma",
    "<": "shift-comma",
    ";": "semicolon",
    ":": "shift-semicolon",
    "'": "apostrophe",
    "\"": "shift-apostrophe",
    "[": "bracket_left",
    "]": "bracket_right",
    "{": "shift-bracket_left",
    "}": "shift-bracket_right",
    "\\": "backslash",
    "|": "shift-backslash",
    "`": "grave_accent",
    "~": "shift-grave_accent",
    "!": "shift-1",
    "@": "shift-2",
    "#": "shift-3",
    "$": "shift-4",
    "%": "shift-5",
    "^": "shift-6",
    "&": "shift-7",
    "*": "shift-8",
    "(": "shift-9",
    ")": "shift-0",
};

function findRepoRoot(start) {
    let current = path.resolve(start);
    while (true) {
        if (fs.existsSync(path.join(current, ".git")) && fs.existsSync(path.join(current, "Makefile"))) {
            return current;
        }
        const parent = path.dirname(current);
        if (parent === current) {
            return path.resolve(start);
        }
        current = parent;
    }
}

const DEFAULT_REPO_ROOT = findRepoRoot(process.cwd());

function failure(error) {
    const message = error instanceof Error ? error.message : String(error);
    return { textResultForLlm: `QEMU tool failed: ${message}`, resultType: "failure" };
}

function withErrorHandling(handler) {
    return async (args) => {
        try {
            return await handler(args);
        } catch (error) {
            return failure(error);
        }
    };
}

function monitorOptions(args) {
    const host = args.host ?? DEFAULT_HOST;
    const port = args.port ?? DEFAULT_PORT;
    if (typeof host !== "string" || host.length === 0 || /[\r\n]/.test(host)) {
        throw new Error("Monitor host must be a non-empty string without newlines.");
    }
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
        throw new Error("Monitor port must be an integer from 1 to 65535.");
    }
    return { host, port, timeoutMs: DEFAULT_TIMEOUT_MS };
}

// QEMU's TCP monitor redraws the command with ANSI readline sequences.
function parseMonitorResponse(raw) {
    const text = raw.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "");
    const newline = text.match(/\r?\n/);
    const body = newline ? text.slice(newline.index + newline[0].length) : text;
    return body.replace(/\(qemu\)\s*$/, "").trim();
}

function monitorCommand(command, options) {
    return new Promise((resolve, reject) => {
        let socket;
        let buffer = "";
        let sent = false;
        let done = false;
        const timer = setTimeout(() => {
            finish(new Error(`Timed out waiting for QEMU monitor command: ${command}`));
        }, options.timeoutMs);

        function finish(error, value) {
            if (done) {
                return;
            }
            done = true;
            clearTimeout(timer);
            if (socket) {
                socket.destroy();
            }
            if (error) {
                reject(error);
            } else {
                resolve(value);
            }
        }

        try {
            socket = net.createConnection({ host: options.host, port: options.port });
        } catch (error) {
            finish(error);
            return;
        }
        socket.setEncoding("utf8");
        socket.on("data", (chunk) => {
            if (done) {
                return;
            }
            buffer += chunk;
            const prompt = buffer.match(/\(qemu\)\s*$/);
            if (!prompt) {
                return;
            }
            if (!sent) {
                sent = true;
                buffer = "";
                try {
                    socket.write(`${command}\n`);
                } catch (error) {
                    finish(error);
                }
                return;
            }
            const raw = buffer.slice(0, prompt.index);
            const result = parseMonitorResponse(raw);
            if (/^\s*(?:error|invalid|unknown)(?::|\s)/i.test(result)) {
                finish(new Error(result));
            } else {
                finish(null, result);
            }
        });
        socket.on("error", (error) => finish(error));
        socket.on("end", () => finish(new Error("QEMU monitor closed the connection")));
    });
}

function fromWslPath(filePath) {
    if (typeof filePath !== "string") {
        return filePath;
    }
    const match = /^\/mnt\/([a-z])\/(.*)$/i.exec(filePath);
    if (!match) {
        return filePath;
    }
    return `${match[1].toUpperCase()}:\\${match[2].replaceAll("/", "\\")}`;
}

function resolveRepoRoot(repoPath) {
    const root = repoPath ? path.resolve(fromWslPath(repoPath)) : DEFAULT_REPO_ROOT;
    if (!fs.existsSync(path.join(root, ".git")) || !fs.existsSync(path.join(root, "Makefile"))) {
        throw new Error(`Not a MantOS repository: ${root}`);
    }
    return root;
}

function toWslPath(filePath) {
    const absolute = path.resolve(filePath);
    const match = /^([A-Za-z]):[\\\/](.*)$/.exec(absolute);
    if (!match) {
        throw new Error("Screenshot output must be an absolute Windows drive path.");
    }
    const wslPath = `/mnt/${match[1].toLowerCase()}/${match[2].replaceAll("\\", "/")}`;
    if (/["\r\n]/.test(wslPath)) {
        throw new Error("Screenshot output path contains unsupported characters.");
    }
    return wslPath;
}

function keyForCharacter(character) {
    if (CHARACTER_KEYS[character]) {
        return CHARACTER_KEYS[character];
    }
    if (/^[a-z]$/.test(character) || /^[0-9]$/.test(character)) {
        return character;
    }
    if (/^[A-Z]$/.test(character)) {
        return `shift-${character.toLowerCase()}`;
    }
    throw new Error(`Unsupported character for QEMU key input: ${JSON.stringify(character)}`);
}

async function typeText(text, options) {
    if (typeof text !== "string") {
        throw new Error("Text must be a string.");
    }
    const normalizedText = text.replaceAll("\r\n", "\n").replaceAll("\r", "\n");
    const delayMs = options.delayMs ?? 40;
    if (!Number.isInteger(delayMs) || delayMs < 0 || delayMs > 1000) {
        throw new Error("delayMs must be an integer from 0 to 1000.");
    }
    for (const character of normalizedText) {
        const key = keyForCharacter(character);
        await monitorCommand(`sendkey ${key} 100`, options);
        if (delayMs > 0) {
            await new Promise((resolve) => setTimeout(resolve, delayMs));
        }
    }
    return `Typed ${normalizedText.length} character${normalizedText.length === 1 ? "" : "s"} into the VM.`;
}

async function readVgaText(options) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "mantos-qemu-vga-"));
    const outputPath = path.join(directory, "vga.bin");
    const wslPath = toWslPath(outputPath);
    try {
        const output = await monitorCommand(
            `pmemsave 0xb8000 4000 ${JSON.stringify(wslPath)}`,
            options,
        );
        if (!fs.existsSync(outputPath)) {
            throw new Error(`QEMU did not create ${outputPath}. ${output}`);
        }
        const data = fs.readFileSync(outputPath);
        if (data.length !== 4000) {
            throw new Error(`Expected 4000 VGA bytes, received ${data.length}.`);
        }
        const rows = [];
        for (let row = 0; row < 25; row += 1) {
            let line = "";
            for (let column = 0; column < 80; column += 1) {
                const character = data[(row * 80 + column) * 2];
                line += character >= 32 && character < 127 ? String.fromCharCode(character) : " ";
            }
            rows.push(line.trimEnd());
        }
        return rows.join("\n");
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const monitorProperties = {
    host: { type: "string", description: "QEMU monitor host", default: DEFAULT_HOST },
    port: { type: "integer", description: "QEMU monitor TCP port", minimum: 1, maximum: 65535, default: DEFAULT_PORT },
};

function mouseDelta(value, name) {
    if (!Number.isSafeInteger(value) || Math.abs(value) > 1000000) {
        throw new Error(`${name} must be a safe integer with absolute value at most 1000000.`);
    }
    return value;
}

async function moveMouse(dx, dy, dz, options) {
    const x = mouseDelta(dx, "dx");
    const y = mouseDelta(dy, "dy");
    const z = dz === undefined ? undefined : mouseDelta(dz, "dz");
    const command = `mouse_move ${x} ${y}${z === undefined ? "" : ` ${z}`}`;
    await monitorCommand(command, options);
    return `Moved QEMU mouse by dx=${x}, dy=${y}${z === undefined ? "" : `, dz=${z}`}.`;
}

async function clickMouse(button, options) {
    if (!Object.hasOwn(MOUSE_BUTTONS, button)) {
        throw new Error("Button must be left, middle, or right.");
    }
    const state = MOUSE_BUTTONS[button];
    await monitorCommand(`mouse_button ${state}`, options);
    await monitorCommand("mouse_button 0", options);
    return `Clicked QEMU ${button} mouse button.`;
}

async function dragMouse(button, dx, dy, options) {
    if (!Object.hasOwn(MOUSE_BUTTONS, button)) {
        throw new Error("Button must be left, middle, or right.");
    }
    const state = MOUSE_BUTTONS[button];
    await monitorCommand(`mouse_button ${state}`, options);
    try {
        await moveMouse(dx, dy, undefined, options);
    } finally {
        await monitorCommand("mouse_button 0", options);
    }
    return `Dragged QEMU ${button} mouse button by dx=${dx}, dy=${dy}.`;
}

const tools = [
    {
        name: "mantos_qemu_status",
        description: "Read MantOS QEMU VM status and attached block devices through its monitor.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                includeRegisters: { type: "boolean", description: "Also include CPU register state", default: false },
            },
            additionalProperties: false,
        },
        skipPermission: true,
        handler: withErrorHandling(async (args) => {
            const options = monitorOptions(args);
            const sections = [
                `VM status:\n${await monitorCommand("info status", options)}`,
                `Block devices:\n${await monitorCommand("info block", options)}`,
            ];
            if (args.includeRegisters) {
                sections.push(`CPU registers:\n${await monitorCommand("info registers", options)}`);
            }
            return sections.join("\n\n");
        }),
    },
    {
        name: "mantos_qemu_screenshot",
        description: "Capture the current QEMU display and return the Windows path of the image.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                format: { type: "string", enum: ["png", "ppm"], default: "png" },
                outputPath: { type: "string", description: "Optional absolute Windows output path; relative paths use the MantOS repository" },
            },
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => {
            const format = args.format ?? "png";
            if (format !== "png" && format !== "ppm") {
                throw new Error("Screenshot format must be png or ppm.");
            }
            let outputPath;
            if (args.outputPath) {
                if (typeof args.outputPath !== "string" || /[\0\r\n]/.test(args.outputPath)) {
                    throw new Error("Screenshot output path is invalid.");
                }
                outputPath = path.resolve(DEFAULT_REPO_ROOT, fromWslPath(args.outputPath));
            } else {
                const directory = fs.mkdtempSync(path.join(os.tmpdir(), "mantos-qemu-"));
                outputPath = path.join(directory, `screen.${format}`);
            }
            fs.mkdirSync(path.dirname(outputPath), { recursive: true });
            const wslPath = toWslPath(outputPath);
            const output = await monitorCommand(
                `screendump ${JSON.stringify(wslPath)} -f ${format}`,
                monitorOptions(args),
            );
            if (!fs.existsSync(outputPath)) {
                throw new Error(`QEMU did not create ${outputPath}. ${output}`);
            }
            const size = fs.statSync(outputPath).size;
            return `Screenshot saved to ${outputPath} (${size} bytes).`;
        }),
    },
    {
        name: "mantos_qemu_sendkey",
        description: "Send one QEMU key combination, such as ret, shift-a, or ctrl-alt-f1, to the VM.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                keys: { type: "string", description: "QEMU sendkey combination" },
                holdMs: { type: "integer", description: "Key hold time in milliseconds", minimum: 1, maximum: 5000, default: 100 },
            },
            required: ["keys"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => {
            if (typeof args.keys !== "string" || !/^[A-Za-z0-9_+-]+$/.test(args.keys)) {
                throw new Error("Keys must contain only QEMU key names, digits, underscores, plus signs, and hyphens.");
            }
            const holdMs = args.holdMs ?? 100;
            if (!Number.isInteger(holdMs) || holdMs < 1 || holdMs > 5000) {
                throw new Error("holdMs must be an integer from 1 to 5000.");
            }
            await monitorCommand(`sendkey ${args.keys} ${holdMs}`, monitorOptions(args));
            return `Sent QEMU keys: ${args.keys}`;
        }),
    },
    {
        name: "mantos_qemu_type",
        description: "Type ASCII text into the MantOS VM using QEMU sendkey events.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                text: { type: "string", description: "Text to type; newline, tab, and backspace are supported" },
                delayMs: { type: "integer", description: "Delay between key events", minimum: 0, maximum: 1000, default: 40 },
            },
            required: ["text"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => {
            const options = monitorOptions(args);
            return await typeText(args.text, { ...options, delayMs: args.delayMs ?? 40 });
        }),
    },
    {
        name: "mantos_qemu_vga_text",
        description: "Read the 80x25 VGA text buffer directly from QEMU memory.",
        parameters: {
            type: "object",
            properties: monitorProperties,
            additionalProperties: false,
        },
        skipPermission: true,
        handler: withErrorHandling(async (args) => await readVgaText(monitorOptions(args))),
    },
    {
        name: "mantos_qemu_serial",
        description: "Read the last lines of a MantOS QEMU serial or log file.",
        parameters: {
            type: "object",
            properties: {
                repoPath: { type: "string", description: "Optional MantOS repository path; defaults to the extension workspace" },
                logName: { type: "string", enum: [...SERIAL_LOGS], default: "serial.log" },
                lines: { type: "integer", description: "Number of lines to return", minimum: 1, maximum: 1000, default: 100 },
            },
            additionalProperties: false,
        },
        skipPermission: true,
        handler: withErrorHandling(async (args) => {
            const logName = args.logName ?? "serial.log";
            if (!SERIAL_LOGS.has(logName)) {
                throw new Error("Unsupported log file.");
            }
            const count = args.lines ?? 100;
            if (!Number.isInteger(count) || count < 1 || count > 1000) {
                throw new Error("lines must be an integer from 1 to 1000.");
            }
            const root = resolveRepoRoot(args.repoPath);
            const filePath = path.join(root, logName);
            if (!fs.existsSync(filePath)) {
                throw new Error(`Log file does not exist: ${filePath}`);
            }
            const lines = fs.readFileSync(filePath, "utf8").split(/\r?\n/);
            if (lines.at(-1) === "") {
                lines.pop();
            }
            const selected = lines.slice(-count);
            return selected.length > 0 ? selected.join("\n") : `( ${logName} is empty )`;
        }),
    },
    {
        name: "mantos_qemu_mouse_move",
        description: "Move the QEMU mouse by relative pixel deltas; optional dz scrolls vertically.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                dx: { type: "integer", description: "Horizontal relative movement" },
                dy: { type: "integer", description: "Vertical relative movement" },
                dz: { type: "integer", description: "Optional vertical wheel delta" },
            },
            required: ["dx", "dy"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => await moveMouse(args.dx, args.dy, args.dz, monitorOptions(args))),
    },
    {
        name: "mantos_qemu_mouse_click",
        description: "Click a QEMU PS/2 mouse button.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                button: { type: "string", enum: Object.keys(MOUSE_BUTTONS), default: "left" },
            },
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => await clickMouse(args.button ?? "left", monitorOptions(args))),
    },
    {
        name: "mantos_qemu_mouse_drag",
        description: "Hold a QEMU mouse button while moving relatively, then release it.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                button: { type: "string", enum: Object.keys(MOUSE_BUTTONS), default: "left" },
                dx: { type: "integer", description: "Horizontal relative movement" },
                dy: { type: "integer", description: "Vertical relative movement" },
            },
            required: ["dx", "dy"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => await dragMouse(args.button ?? "left", args.dx, args.dy, monitorOptions(args))),
    },
    {
        name: "mantos_qemu_mouse_scroll",
        description: "Scroll the QEMU mouse wheel vertically by relative notches.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                dz: { type: "integer", description: "Vertical wheel delta; positive is up, negative is down" },
            },
            required: ["dz"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => await moveMouse(0, 0, args.dz, monitorOptions(args))),
    },
    {
        name: "mantos_qemu_control",
        description: "Reset, pause, or resume the MantOS QEMU VM through its monitor.",
        parameters: {
            type: "object",
            properties: {
                ...monitorProperties,
                action: { type: "string", enum: Object.keys(CONTROL_COMMANDS) },
            },
            required: ["action"],
            additionalProperties: false,
        },
        handler: withErrorHandling(async (args) => {
            const command = CONTROL_COMMANDS[args.action];
            if (!command) {
                throw new Error("Action must be reset, pause, or resume.");
            }
            const output = await monitorCommand(command, monitorOptions(args));
            return `QEMU ${args.action} command completed.${output ? `\n${output}` : ""}`;
        }),
    },
];

await joinSession({
    tools: { definitions: tools },
});
