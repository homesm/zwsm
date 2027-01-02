#!/usr/bin/env python3
"""The licence texts and copyright notices of everything third parties wrote that is compiled into
a program or its web interface, as one text file that goes into the packages beside LICENSE and
NOTICE. Run inside the builder image; Python's standard library only.

  python3 -B packaging/licences.py collect --title HomeSM --package homesm --targets "<triples>" \\
      [--manifest <folder>] [--features <list>] [--no-default-features] [--npm <folder>] \\
      [--also "<name>, <licence>=<file>"]... --out <file>
      Of one program: the crates it is built from on any of the targets (not what only builds or
      tests it), the packages of its web interface that are not for development, what Rust, zig and
      the C library add, and each --also, for data made from another project's files.
      Exits 1, naming every one, when something has no licence text. A project that publishes its
      crate or package without one gets it from its repository into packaging/licences/<name>.txt.

  python3 -B packaging/licences.py merge --title HomeSM --out <file> <file>...
      Several such files as one, each text in it once.

What offers Apache-2.0 as a choice is used under it, so that its one text stands for all of them;
its notices go in with it, and the licences of other people's code inside it. Of everything else
every licence file it has goes in. The same input gives the same file, byte for byte.
"""
import argparse
import html
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
APACHE = HERE.parent / 'LICENSE'
# The texts that are missing where they should be, by the crate's or package's name.
OWN_TEXTS = HERE / 'licences'

PART_RULE = '=' * 78
TEXT_RULE = '-' * 78
LICENCE_FILE = re.compile(r'(licen[cs]es?|copying|copyright|notice|unlicense|patents|third[-_]?party.*)([-._].*)?$', re.I)
# What goes in beside Apache-2.0: notices, and the licences of code by others.
NOTICE_FILE = re.compile(r'(notice|copyright)([-._].*)?$|.*third[-_]?party', re.I)
NOT_TEXT = {'.c', '.h', '.html', '.js', '.json', '.mjs', '.py', '.rs', '.sh', '.toml', '.ts', '.yml', '.yaml'}
# Folders whose files are not compiled in.
LEFT_OUT = {'.git', 'benches', 'examples', 'fuzz', 'node_modules', 'target', 'test', 'tests'}
MAX_DEPTH = 5
MAX_TEXT = 256 * 1024


class Problem(Exception):
    """Something the file cannot be made with."""


# --- licence expressions

def allows(expression, licence):
    """Whether the SPDX expression lets somebody choose the one licence and no other."""
    tokens = re.findall(r'\(|\)|[^\s()]+', re.sub(r'\s*/\s*', ' OR ', expression or ''))
    at = 0

    def peek():
        return tokens[at].upper() if at < len(tokens) else ''

    def take():
        nonlocal at
        if at >= len(tokens):
            raise Problem(f'"{expression}" is not a licence expression')
        at += 1
        return tokens[at - 1]

    def one():
        token = take()
        if token == '(':
            value = either()
            if take() != ')':
                raise Problem(f'"{expression}" is not a licence expression')
            return value
        if peek() == 'WITH':
            take()
            take()
            return False
        return token == licence

    def both():
        value = one()
        while peek() == 'AND':
            take()
            value = one() and value
        return value

    def either():
        value = both()
        while peek() == 'OR':
            take()
            value = both() or value
        return value

    if not tokens:
        return False
    value = either()
    if at != len(tokens):
        raise Problem(f'"{expression}" is not a licence expression')
    return value


# --- texts

def tidy(text):
    """A text without the differences nobody sees: line ends, spaces at a line's end, a mark at the
    file's beginning, empty lines around it."""
    lines = [line.rstrip() for line in text.lstrip('\ufeff').replace('\r\n', '\n').replace('\r', '\n').split('\n')]
    while lines and not lines[0]:
        lines.pop(0)
    while lines and not lines[-1]:
        lines.pop()
    return '\n'.join(lines)


def squeezed(text):
    return ' '.join(text.split())


def read(path):
    if path.stat().st_size > MAX_TEXT:
        raise Problem(f'{path} is larger than {MAX_TEXT} bytes: not a licence text')
    data = path.read_bytes()
    try:
        return tidy(data.decode('utf-8'))
    except UnicodeDecodeError:
        return tidy(data.decode('latin-1'))


def apache():
    return read(APACHE)


def is_apache(text):
    """The Apache License 2.0 and nothing else, whoever the line of its appendix names."""
    words = squeezed(text).lower()
    return (words.startswith('apache license version 2.0, january 2004')
            and 'end of terms and conditions' in words and len(words) < 12000)


def licence_files(folder):
    """The licence files of an unpacked crate or package, its own first."""
    found = []

    def walk(directory, depth, all_of_them):
        entries = sorted(directory.iterdir(), key=lambda p: p.name)
        for path in entries:
            if path.is_file() and path.suffix.lower() not in NOT_TEXT and (all_of_them or LICENCE_FILE.match(path.name)):
                found.append(path)
        for path in entries:
            if path.is_dir() and not path.is_symlink() and path.name.lower() not in LEFT_OUT and depth < MAX_DEPTH:
                walk(path, depth + 1, re.fullmatch(r'licen[cs]es?', path.name, re.I) is not None)

    walk(folder, 0, False)
    return found


class Collection:
    """Which parts stand under which text."""

    def __init__(self):
        self.texts = {}     # squeezed text: [text, {part}]
        self.missing = []

    def add(self, part, text):
        if is_apache(text):
            text = apache()
        if not text:
            raise Problem(f'{part}: an empty licence text')
        if PART_RULE in text.split('\n') or TEXT_RULE in text.split('\n'):
            # Such a line would end the text when the file is read again.
            text = '\n'.join(line[:-1] if line in (PART_RULE, TEXT_RULE) else line for line in text.split('\n'))
        entry = self.texts.setdefault(squeezed(text), [text, set()])
        entry[0] = min(entry[0], text)
        entry[1].add(part)

    def add_folder(self, name, version, licence, folder, home):
        """A crate or a package from where it is unpacked."""
        part = f'{name} {version}, {licence or "licence in its text"}'
        # Who passes on a program with it says where its source is.
        if licence and 'MPL-' in licence:
            part += f', source: {home}'
        files = licence_files(folder)
        if allows(licence, 'Apache-2.0'):
            self.add(part, apache())
            files = [f for f in files if f.parent != folder or NOTICE_FILE.match(f.name)]
        elif not files:
            own = OWN_TEXTS / f"{name.lstrip('@').replace('/', '-')}.txt"
            if not own.is_file():
                self.missing.append(f'{name} {version} ({licence or "no licence named"}), {home or "no address"}')
                return
            files = [own]
        for path in files:
            text = read(path)
            if text:
                self.add(part, text)

    def render(self, title):
        def order(entry):
            parts = sorted(entry[1], key=lambda p: (p.lower(), p))
            return (not is_apache(entry[0]), parts[0].lower(), parts[0], squeezed(entry[0]))

        out = [f'Third-party software in {title}', '',
               'The programs and the web interface contain the software named here, each part under',
               'the licence below its name. Where a choice of licences includes Apache-2.0, the part',
               'is used under that one.', '']
        for text, parts in sorted(self.texts.values(), key=order):
            out.append(PART_RULE)
            out += [f'  {part}' for part in sorted(parts, key=lambda p: (p.lower(), p))]
            out += [TEXT_RULE, text, '']
        return '\n'.join(out)

    def read_file(self, path):
        lines = Path(path).read_text(encoding='utf-8').split('\n')
        starts = [i for i, line in enumerate(lines) if line == PART_RULE]
        if not starts:
            raise Problem(f'{path} names no third-party software: packaging/licences.py collect makes such a file')
        for start, end in zip(starts, starts[1:] + [len(lines)]):
            section = lines[start + 1:end]
            if TEXT_RULE not in section:
                raise Problem(f'{path}, line {start + 1}: names without a licence text')
            at = section.index(TEXT_RULE)
            for part in section[:at]:
                self.add(part.strip(), tidy('\n'.join(section[at + 1:])))


# --- what a program is made of

def run(command, folder):
    done = subprocess.run(command, cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if done.returncode:
        raise Problem(f'{" ".join(command)} failed:\n{done.stderr.decode("utf-8", "replace").strip()}')
    return done.stdout.decode('utf-8')


def is_ours(package):
    """HomeSM's own crates and the program's: by path or from HomeSM's repository. A dependency with a
    change of ours, in a folder vendor/, is still its authors'."""
    if package['source'] is None:
        return 'vendor' not in Path(package['manifest_path']).parts
    return package['source'].startswith('git+https://github.com/homesm/')


def crates(collection, args):
    folder = Path(args.manifest)
    known = {}
    for p in json.loads(run(['cargo', 'metadata', '--locked', '--all-features', '--format-version', '1'], folder))['packages']:
        known.setdefault((p['name'], p['version']), []).append(p)
    features = (['--no-default-features'] if args.no_default_features else []) + (['--features', args.features] if args.features else [])
    used = set()
    for target in args.targets.split():
        listed = run(['cargo', 'tree', '--locked', '--package', args.package, *features, '--target', target,
                      '--edges', 'normal,no-proc-macro', '--prefix', 'none', '--format', '{p}'], folder)
        for line in listed.split('\n'):
            m = re.match(r'(\S+) v(\S+)', line)
            if m:
                used.add((m[1], m[2]))
    count = 0
    for key in sorted(used):
        if key not in known:
            raise Problem(f'cargo metadata does not know {key[0]} {key[1]}, which cargo tree names')
        for p in known[key]:
            if is_ours(p):
                continue
            count += 1
            collection.add_folder(p['name'], p['version'], p['license'], Path(p['manifest_path']).parent, p['repository'])
    return count


def npm(collection, folder):
    lock = json.loads((folder / 'package-lock.json').read_text(encoding='utf-8'))
    count = 0
    for place, entry in sorted(lock['packages'].items()):
        if not place or entry.get('dev') or entry.get('link'):
            continue
        at = folder / place
        if not (at / 'package.json').is_file():
            if entry.get('optional'):
                continue
            raise Problem(f'{at} is not there: npm ci puts it there')
        package = json.loads((at / 'package.json').read_text(encoding='utf-8'))
        home = package.get('repository')
        collection.add_folder(package['name'], package['version'], package.get('license') or entry.get('license'), at,
                              home.get('url') if isinstance(home, dict) else home)
        count += 1
    return count


def rust_notices(page, name):
    """The notices of one crate from the page Rust publishes about its library."""
    m = re.search(rf'<h3>\S+ {re.escape(name)}-(\d[^<]*)</h3>(.*?)(?=<h3>|\Z)', page, re.S)
    texts = [tidy(html.unescape(t)) for t in re.findall(r'<pre>(.*?)</pre>', m[2], re.S)] if m else []
    if not texts:
        raise Problem(f"Rust's COPYRIGHT-library.html has no notice of {name}: look at what its library is made of now")
    return m[1], texts


def toolchain(collection, targets):
    """What the compiler and the linker put into every program. Everything in Rust's library offers
    Apache-2.0 but the parts named here; what comes from LLVM asks for no notice in a program."""
    version = run(['rustc', '--version'], HERE).split()[1]
    rust = Path(run(['rustc', '--print', 'sysroot'], HERE).strip()) / 'share/doc/rust'
    if not (rust / 'COPYRIGHT-library.html').is_file():
        raise Problem(f'{rust}/COPYRIGHT-library.html is not there: Rust brings it with the compiler')
    library = f"Rust's standard library {version}"
    collection.add(f'{library}, MIT OR Apache-2.0', apache())
    collection.add(f"{library}: Unicode's tables, Unicode-3.0", read(rust / 'licenses/Unicode-3.0.txt'))
    collection.add(f'{library}: libm, MIT', read(OWN_TEXTS / 'rust-libm.txt'))
    memchr, texts = rust_notices((rust / 'COPYRIGHT-library.html').read_text(encoding='utf-8'), 'memchr')
    for text in texts:
        collection.add(f'{library}: memchr {memchr}, Unlicense OR MIT', text)
    musl, windows = any('-musl' in t for t in targets), any('-windows-' in t for t in targets)
    if musl or windows:
        found = shutil.which('zig')
        if not found:
            raise Problem('zig is not there, which links the programs for Linux and Windows')
        zig = Path(os.path.realpath(found)).parent
        collection.add(f"zig's compiler runtime {run(['zig', 'version'], HERE).strip()}, MIT", read(zig / 'LICENSE'))
        if musl:
            collection.add('musl, the C library of the programs for Linux, MIT', read(zig / 'lib/libc/musl/COPYRIGHT'))
        if windows:
            collection.add('mingw-w64, the C runtime of the programs for Windows, ZPL-2.1', read(zig / 'lib/libc/mingw/COPYING'))


def write(path, text):
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_bytes(text.encode('utf-8'))


def collect(args):
    collection = Collection()
    counted = crates(collection, args)
    packages = npm(collection, Path(args.npm)) if args.npm else 0
    toolchain(collection, args.targets.split())
    for also in args.also:
        name, mark, path = also.partition('=')
        if not mark:
            raise Problem(f'--also "{also}" is not <name>, <licence>=<file>')
        file = Path(args.manifest) / path
        if not file.is_file():
            raise Problem(f'{file} is not there, which --also names for {name}')
        collection.add(name, read(file))
    if collection.missing:
        raise Problem('no licence text of:\n' + '\n'.join(f'  {m}' for m in collection.missing)
                      + '\nIts repository has one: put that text into packaging/licences/<name>.txt of HomeSM.')
    write(args.out, collection.render(args.title))
    print(f'licences: {args.title}: {counted} crates, {packages} packages of the web interface, '
          f'{len(collection.texts)} texts, {Path(args.out).stat().st_size} bytes in {args.out}')


def merge(args):
    collection = Collection()
    for path in args.files:
        collection.read_file(path)
    write(args.out, collection.render(args.title))
    print(f'licences: {args.title}: {len(args.files)} files as one, {len(collection.texts)} texts, '
          f'{Path(args.out).stat().st_size} bytes in {args.out}')


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    c = commands.add_parser('collect')
    c.add_argument('--title', required=True)
    c.add_argument('--package', required=True)
    c.add_argument('--targets', required=True)
    c.add_argument('--manifest', default='.')
    c.add_argument('--features', default='')
    c.add_argument('--no-default-features', action='store_true')
    c.add_argument('--npm')
    c.add_argument('--also', action='append', default=[])
    c.add_argument('--out', required=True)
    c.set_defaults(do=collect)
    m = commands.add_parser('merge')
    m.add_argument('--title', required=True)
    m.add_argument('--out', required=True)
    m.add_argument('files', nargs='+')
    m.set_defaults(do=merge)
    args = parser.parse_args(argv)
    try:
        args.do(args)
    except Problem as e:
        print(f'licences: {e}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
