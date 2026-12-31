# Alisio

Sistema operativo de escritorio para x86_64, con kernel propio, escrito desde cero en Rust.

**Estado:** fase 1, el kernel. En QEMU arranca, muestra su registro en pantalla y guarda en el USB el informe de un fallo.
Ejecuta programas que hablan entre sí, y si uno falla, los demás siguen. No se ha probado en hardware real. Detalle en
[docs/STATE.md](docs/STATE.md).

## Compilar y probar

En Debian o Ubuntu, con [rustup](https://rustup.rs) instalado:

```sh
tools/setup-dev.sh    # una vez: QEMU, firmware UEFI y utilidades
cargo xtask test      # compila, arranca y comprueba todo
cargo xtask run       # arranca una vez y muestra la salida
cargo xtask measure   # mide el rendimiento y lo guarda en docs/rendimiento
```

## Estructura

| Carpeta | Contenido |
|---|---|
| `abi/` | Tipos compartidos: contratos de arranque y con los programas |
| `boot/` | Cargador UEFI |
| `kernel/` | Kernel. `core/`: lógica sin hardware. `heap/`: montón. `arch/x86_64/`: acceso a la CPU y sus puertos |
| `libs/` | Bibliotecas propias: lector de ELF, tablas de páginas, texto en pantalla y archivos en FAT32 |
| `user/` | Los programas y la biblioteca que usan para hablar con el kernel |
| `xtask/` | Compilación, imagen de disco y pruebas en QEMU |
| `tools/hwinfo/` | Inventario de hardware de los portátiles |
| `docs/` | [Especificación](docs/SPEC.md), [estado](docs/STATE.md), [hardware](docs/HARDWARE.md), [decisiones](docs/adr/README.md), [rendimiento](docs/rendimiento/README.md) |

Las demás carpetas previstas (`drivers/`, `services/`, `personalities/`, `desktop/`, `ports/`, `bench/`) se crearán cuando
entre su primer código.
