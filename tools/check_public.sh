#!/usr/bin/env bash
# #32：公開リポジトリに入れてはいけないものが混ざっていないかを CI で確かめる。
# 見つかったら場所を出して失敗する。誤検知のときはこのファイルのパターンを直す。
set -u
cd "$(git rev-parse --show-toplevel)"
bad=0

# 1. 鍵・トークンらしい文字列
if git grep -nIE 'BEGIN ([A-Z]+ )?PRIVATE KEY|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[abp]-[0-9A-Za-z-]{10,}|sk-ant-[A-Za-z0-9-]{10,}' -- . ':!tools/check_public.sh'; then
  echo "::error::鍵やトークンらしい文字列があります"; bad=1
fi

# 2. 鍵ファイル・環境ファイル・DLL
if git ls-files | grep -iE '(^|/)\.env$|\.(pem|key|pfx|p12|dll)$'; then
  echo "::error::公開リポジトリに置かないファイルがあります"; bad=1
fi

# 3. 作者の手元のフォルダ名
if git grep -nIiE 'D:[\\/]+claude' -- . ':!tools/check_public.sh'; then
  echo "::error::手元のフォルダのパスが入っています"; bad=1
fi

# 4. 年齢確認の Cookie。使ってよいのは PC 版ゲームの題名の取得（PC_TITLE_COOKIE）だけ（docs/POLICY.md）
if git grep -nIi 'age_check' -- . ':!tools/check_public.sh' ':!docs/POLICY.md' | grep -v ':const PC_TITLE_COOKIE: '; then
  echo "::error::題名の取得以外で年齢確認の Cookie を使っています"; bad=1
fi

if [ "$bad" -eq 0 ]; then echo "公開して問題になりそうなものは見つかりませんでした"; fi
exit "$bad"
