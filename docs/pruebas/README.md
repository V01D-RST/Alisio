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

# Pruebas en los portátiles

| Prueba | Equipo | Resultado |
|---|---|---|
| [1. Arrancar](01-lenovo.md) | Lenovo LOQ 15IAX9 | [Arranca y todo funciona, salvo guardar el registro](01-lenovo-resultado.md) |

## Para la prueba 2

La hace el usuario cuando estén las tareas 1 a 12 de la [fase 2](../fase-2-tareas.md). Lo que hay que mirar de lo ya hecho:

- **El registro** ([#38](https://github.com/V01D-RST/Alisio/issues/38)): foto de la pantalla final en los dos arranques. El segundo dice cómo
  ha encontrado el cargador cada copia, y si ha guardado `LOG01.TXT`.
- **El registro que se guarda solo:** los archivos de `\ALISIO\LOGS`, uno por arranque. Deben estar completos aunque el equipo se apague con
  el botón. La imagen tiene que ser nueva: las anteriores no tienen esa carpeta.
- **El USB:** `dispositivos` debe mostrarlo, con su partición. Si hay otro USB a mano, conectarlo en marcha: Alisio solo lo lee.
- **Los códigos QR:** escanearlos con el móvil. Basta con uno para saber si se leen; con una foto buena, enviada como archivo, se recupera
  el registro entero.
- **El teclado y las órdenes:** `ayuda`, `programas`, `memoria` y `dispositivos`, con una foto de cada una. Después `medir`, sin tocar nada
  hasta que acabe, y `reiniciar`: sin él, el equipo no guarda el registro.
- **`full switch`** ([#37](https://github.com/V01D-RST/Alisio/issues/37)): antes, 30,8 µs.

## Publicar una versión

La imagen de cada prueba sale en [Releases](https://github.com/V01D-RST/Alisio/releases), con su SHA-256 y el enlace a las instrucciones.
La publica el dueño del repositorio, y nadie más:

1. En GitHub, pestaña **Actions**, elige **Publicar versión de prueba** en la lista de la izquierda.
2. Pulsa **Run workflow** y deja la rama `main`.
3. Escribe el nombre de la versión, el siguiente al último publicado: `v0.0.1-preview.2`, `v0.0.1-preview.3`…
4. Escribe el archivo con las instrucciones, por ejemplo `01-lenovo.md`, y pulsa el botón verde **Run workflow**.

Tarda unos 10 minutos. Compila `main`, pasa todas las pruebas y solo entonces publica. Si algo falla, no se publica nada.

`cargo xtask release v0.0.1-preview.2 01-lenovo.md` prepara lo mismo en `target/alisio`, sin publicarlo.
