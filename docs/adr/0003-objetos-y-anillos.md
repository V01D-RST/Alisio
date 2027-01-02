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

# 0003. Objetos con permisos, canales y anillos

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Estilo POSIX y ampliar después | Conocido | Windows y binder encajan mal, y añadirlo tarde es caro |
| **Objetos con permisos, estilo Zircon/NT** | Un solo modelo para seguridad, esperas e IPC | Diseño inicial más largo |

## Decisión

- Todo recurso es un objeto al que se accede con un identificador que lleva permisos. No hay acceso global a nada.
- **Control por canales:** mensajes cortos que pueden transferir objetos.
- **Datos por anillos** en memoria compartida: disco, red y gráficos hacen pocas llamadas al sistema.
- La interfaz de la fase 1 debe dejar sitio, aunque se programe después, para:

| Primitiva | Quién la necesita |
|---|---|
| Esperar a uno o a todos los objetos, de forma atómica | Windows |
| Futex | Linux |
| Interrumpir un hilo y desviarlo | Señales de Linux y macOS |
| Clonar un espacio de memoria con copia en escritura | `fork` |
| Herencia de prioridad entre procesos | Binder |
| Memoria y sincronización compartibles con la gráfica | Mesa, compositor |

## Motivo

Es la única opción en la que las personalidades no obligan a rediseñar el núcleo más adelante.

## Qué nos haría cambiar de idea

Que el prototipo de la fase 1 no pueda expresar alguna primitiva de la tabla sin rodeos.
