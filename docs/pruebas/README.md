# Pruebas en los portátiles

| Prueba | Equipo | Resultado |
|---|---|---|
| [1. Arrancar](01-lenovo.md) | Lenovo LOQ 15IAX9 | [Arranca y todo funciona, salvo guardar el registro](01-lenovo-resultado.md) |

## Publicar una versión

La imagen de cada prueba sale en [Releases](https://github.com/V01D-RST/Alisio/releases), con su SHA-256 y el enlace a las instrucciones.
La publica el dueño del repositorio, y nadie más:

1. En GitHub, pestaña **Actions**, elige **Publicar versión de prueba** en la lista de la izquierda.
2. Pulsa **Run workflow** y deja la rama `main`.
3. Escribe el nombre de la versión, el siguiente al último publicado: `v0.0.1-preview.2`, `v0.0.1-preview.3`…
4. Escribe el archivo con las instrucciones, por ejemplo `01-lenovo.md`, y pulsa el botón verde **Run workflow**.

Tarda unos 10 minutos. Compila `main`, pasa todas las pruebas y solo entonces publica. Si algo falla, no se publica nada.

`cargo xtask release v0.0.1-preview.2 01-lenovo.md` prepara lo mismo en `target/alisio`, sin publicarlo.
