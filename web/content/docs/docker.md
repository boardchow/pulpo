---
title: Run your app in each workspace
description: "Run your app in several workspaces at once, each on its own ports and, with Docker Compose, its own containers and database."
section: Guides
order: 10
---

Run your app in several workspaces at once, each on its own ports and, with Docker Compose, its own containers and database. This works in isolated [workspaces](/docs/projects-and-workspaces); a workspace in the repo folder runs your app as you always do.

## Use the workspace's ports

Pulpo keeps ten free ports for each isolated workspace, from 30000 up. The first one is in `PULPO_PORT`. Without a Compose file, `PORT` has it too, which many dev servers read. To start a server on it, run this in the workspace's terminal:

```sh
python3 -m http.server "$PULPO_PORT"
```

The agent and every terminal of the workspace also have `PULPO_WORKSPACE_NAME`, `PULPO_ROOT_PATH` (the project's folder) and `PULPO_WORKSPACE_PATH`. See [every variable](/docs/configuration#environment-variables).

## Use Docker Compose

Read host ports from variables, with the project's own port as the default:

```yaml
services:
  app:
    build: .
    ports:
      - ${APP_PORT:-8080}:8080
```

Pulpo finds each variable on the host side of a `ports` entry and gives each workspace its own port for it. When you create a workspace, its setup then:

::steps
1. Reuses the images the project built, for services with `build` and no `image`.
2. Copies the project's database, if a service runs a MySQL, MariaDB, Postgres or PostGIS image. Without a database to copy, the workspace starts from a fresh one.
3. Runs `docker compose up -d --build`, which only builds again what changed since the project's images, like a new dependency.
::

Each workspace is its own Compose project, so containers, networks and volumes never collide. Containers that mount the workspace's folder also get the project's `.git`, read only, so git works inside them.

The [setup log](/docs/workspace-setup#watch-the-setup-log) ends with each port, like `APP_PORT: localhost:30010`.

## Fix what can't be isolated

The setup log warns about what two workspaces would share:

| Warning | Fix |
| --- | --- |
| A fixed host port, like `3000:3000` | Read it from a variable, like `${WEB_PORT:-3000}:3000` |
| A fixed `container_name` | Remove it |
| A volume with a fixed `name` | Remove the `name` |

## Change what Pulpo guessed

Pulpo guesses the ports, images and database from the Compose file. To change them, edit `~/.config/pulpo/repos/<repo>.toml`, where `<repo>` is the repository's folder name. See [Repository settings](/docs/configuration#repository-settings).

Deleting a workspace removes its containers, its volumes and its images.
