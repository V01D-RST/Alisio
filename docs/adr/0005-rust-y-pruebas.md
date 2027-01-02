<!--
Copyright 2027 V01D-RST

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

# 0005. Rust estable, cero dependencias y pruebas fuera de QEMU

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Rust nightly | Más funciones para kernels | Se rompe con las actualizaciones |
| **Rust estable, versión fija** | Reproducible | Algo más de ensamblador propio |

## Decisión

- La versión exacta está en `rust-toolchain.toml`. Un target propio para nuestras aplicaciones puede requerir nightly más
  adelante; se consultaría.
- Cargador, kernel y `xtask` no tienen dependencias externas. `xtask` genera la imagen, lanza QEMU, limita el tiempo y
  devuelve éxito o error.
- El kernel no usa registros SSE ni AVX. El resto del sistema se compilará para x86-64-v3 (AVX2).
- `unsafe` sin comentario `SAFETY:` no compila en CI.

**Tres niveles de prueba**

| Nivel | Qué prueba | Dónde |
|---|---|---|
| Unitarias | Lógica sin hardware, con fallos simulados | PC de desarrollo y CI |
| QEMU | El sistema entero, arrancando desde un USB emulado | Nube (emulado) y CI (con KVM) |
| Portátiles | Lo que depende del hardware real, y todo el rendimiento | Lo ejecuta el usuario |

La emulación de QEMU 8.2 no ofrece PCID, INVPCID, x2APIC, TSC-deadline ni núcleos P/E. Cada una de esas rutas necesita una
alternativa que sí se pruebe, y solo se activa donde la CPU la declare.

## Qué nos haría cambiar de idea

Necesitar más de unos pocos rodeos por falta de una función de nightly.
