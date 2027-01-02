# Публикация выпуска GitHub: source. Нужны `die`, gh (GH_TOKEN, GITHUB_REPOSITORY).

# Все выпуски строками `<тег> <черновик: true|false>`. Список, а не `release view`: отказ сети не должен читаться как
# «выпуска нет».
releases() { gh api --paginate "repos/$GITHUB_REPOSITORY/releases" --jq '.[] | "\(.tag_name) \(.draft)"'; }
# $1 = тег, $2 = вывод `releases`.
release_absent() {
    ! cut -d' ' -f1 <<<"$2" | grep -qxF -- "$1" || die "release $1 already exists: versions are never republished"
}
# Атомарно: черновик со всеми вложениями, затем публикация; отказ на полпути снимает свой черновик.
#   create_release <тег> <заголовок> <заметки> <каталог вложений> [флаг gh…]
create_release() {
    local tag="$1" title="$2" notes="$3" dir="$4"
    shift 4
    draft_tag="$tag"
    trap drop_draft EXIT
    gh release create "$tag" --draft --verify-tag --title "$title" --notes "$notes" "$@" "$dir"/*
    gh release edit "$tag" --draft=false
    trap - EXIT
}
# Только черновик: опубликованный выпуск не удаляется никогда.
drop_draft() {
    [[ "$(gh release view "$draft_tag" --json isDraft --jq .isDraft 2>/dev/null)" != true ]] || gh release delete "$draft_tag" --yes
}
