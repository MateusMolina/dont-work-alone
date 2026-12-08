(ns corpus-index
  "Self-contained @workflow/indexer for the conformance corpus (test/corpus/**/cases.edn).
  Prints medl text with one `:test` block per case and its `:satisfy` references, so it works
  from an exported git archive without a sibling ../medl checkout."
  (:require [babashka.fs :as fs]
            [clojure.edn :as edn]
            [clojure.string :as str]))

(defn- format-case [group {:keys [name satisfy]}]
  (let [id (str group "+" name)
        sats (map #(str "[:satisfy @" % "]") satisfy)]
    (str "[:test [#" id "]"
         (when (seq sats) (str " " (str/join " " sats)))
         "]")))

(defn -main [& _]
  (let [files (sort (map str (fs/glob "test/corpus" "**/cases.edn")))]
    (doseq [f files
            :let [group (str (fs/file-name (fs/parent f)))
                  data (edn/read-string (slurp f))]
            c (:cases data)]
      (println (format-case group c)))))
