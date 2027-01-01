# The machines a subsystem's module is built for, the command that builds it, and the name its
# program gets in HomeSM's out/<name>/, which packaging/dist.sh and subsystems.lock use. Sourced by
# module.sh, by HomeSM's own packaging and by the organisation's shared release of a module.
#
#   target                            program in out/<name>/   the package that takes it
#   riscv64gc-unknown-linux-musl      <name>.riscv64           the SMHUB package, the RISC-V Linux archive
#   x86_64-unknown-linux-musl         <name>.x86_64            the Linux archive for x86-64, the image
#   x86_64-pc-windows-gnu             <name>.exe               the Windows archive
#   aarch64-unknown-linux-musl        <name>.aarch64           the Linux archive for ARM 64-bit, the image
#   armv7-unknown-linux-musleabihf    <name>.armv7             the Linux archive for ARM 32-bit
#   aarch64-linux-android             <name>.android_aarch64   the Android archive for ARM 64-bit
#   armv7-linux-androideabi           <name>.android_armv7     the Android archive for ARM 32-bit
#
# A module lives on its own and has numbers of its own. Its release's job gives the number in
# MODULE_VERSION (0.9.0-beta.1), which the build hands to the module's build.rs; without it the
# program has the version in the module's Cargo.toml.
#
# macOS is not built here: linking for it needs Apple's SDK (packaging/macos.sh, on a Mac).

MODULE_TARGETS="riscv64gc-unknown-linux-musl x86_64-unknown-linux-musl x86_64-pc-windows-gnu aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf aarch64-linux-android armv7-linux-androideabi"

# module_cargo <target>: the cargo command for a target. Android is built with the NDK's clang,
# which the builder image names as the C compiler and linker; the others through zig.
module_cargo() {
    case "$1" in
        *-android*) echo "cargo build" ;;
        *) echo "cargo zigbuild" ;;
    esac
}

# module_program <name> <target>: the program's name in out/<name>/.
module_program() {
    case "$2" in
        riscv64*) echo "$1.riscv64" ;;
        x86_64-unknown-linux-musl) echo "$1.x86_64" ;;
        x86_64-pc-windows-gnu) echo "$1.exe" ;;
        aarch64-unknown-linux-musl) echo "$1.aarch64" ;;
        armv7-unknown-linux-musleabihf) echo "$1.armv7" ;;
        aarch64-linux-android) echo "$1.android_aarch64" ;;
        armv7-linux-androideabi) echo "$1.android_armv7" ;;
        *) echo "module-targets.sh: no program name for $2" >&2; return 1 ;;
    esac
}

# module_bin <name> <target>: the file cargo leaves in <target dir>/<target>/<profile>/.
module_bin() {
    case "$2" in
        *-windows-*) echo "$1.exe" ;;
        *) echo "$1" ;;
    esac
}

# module_tidy <checkout>: removes the empty object file cargo-zigbuild leaves in the folder a build
# runs in, which is the subsystem's checkout.
module_tidy() {
    rm -f "$1/.intentionally-empty-file.o"
}
